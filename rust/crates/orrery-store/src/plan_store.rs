//! Persistence for the planning layer: document collections for plans, dependencies, risks and
//! decisions, plus the append-only plan journal.
//!
//! Files: `<dir>/plans.json`, `<dir>/dependencies.json`, `<dir>/risks.json`, `<dir>/decisions.json`,
//! `<dir>/plans/<planId>.jsonl` (journal).

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, Listeners, Logger, Result, Subscription, finish, node_path, system_clock};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_model::{Decision, Dependency, Plan, PlanEvent, PlanEventInput, Risk};
use serde::ser::{Serialize, SerializeMap as _, Serializer};

use crate::document_store::{DocumentStore, InMemoryDocumentStore, JsonFileDocumentStore};
use crate::jsonl_log::{JsonlLogDir, Sequenced};
use crate::schemas::parse;

pub type PlanEventListener = Rc<dyn Fn(&PlanEvent)>;

#[async_trait(?Send)]
pub trait PlanJournal {
    async fn append(&self, input: PlanEventInput) -> Result<PlanEvent>;
    async fn read(&self, plan_id: &str) -> Result<Vec<PlanEvent>>;
    async fn list_plans(&self) -> Result<Vec<String>>;
    /// Every event, or those of `plan_id`. Dropping the subscription ends it.
    #[must_use = "dropping the subscription removes the listener"]
    fn subscribe(&self, listener: PlanEventListener, plan_id: Option<&str>) -> Subscription;
}

/// What every plan journal does around the keeping of events: it stamps them and tells listeners.
pub struct PlanEventPublisher {
    clock: Rc<dyn Clock>,
    listeners: Listeners<PlanEvent>,
}

impl PlanEventPublisher {
    pub fn new(clock: Rc<dyn Clock>) -> Self {
        PlanEventPublisher {
            clock,
            listeners: Listeners::new(),
        }
    }

    /// The event that `input` becomes at `seq`. See [`EventPublisher::stamp`](crate::EventPublisher).
    pub fn stamp(&self, input: PlanEventInput, seq: i64) -> PlanEvent {
        let id = new_id_at(IdPrefix::PlanEvent, self.clock.now().try_into().unwrap_or(0));
        input.into_event(id, seq, self.clock.iso_now())
    }

    /// Notify only after the append has committed.
    pub fn publish(&self, event: &PlanEvent) {
        self.listeners.emit(event);
    }

    pub fn subscribe(&self, listener: PlanEventListener, plan_id: Option<&str>) -> Subscription {
        // As in JavaScript, an empty plan id filters nothing.
        let plan_id = plan_id.unwrap_or_default().to_owned();
        self.listeners.subscribe(move |event| {
            if plan_id.is_empty() || plan_id == event.plan_id {
                listener(event);
            }
        })
    }
}

struct InMemoryPlans {
    plans: RefCell<IndexMap<String, Vec<PlanEvent>>>,
    publisher: PlanEventPublisher,
}

#[derive(Clone)]
pub struct InMemoryPlanJournal(Rc<InMemoryPlans>);

impl Default for InMemoryPlanJournal {
    fn default() -> Self {
        Self::new(system_clock())
    }
}

impl InMemoryPlanJournal {
    pub fn new(clock: Rc<dyn Clock>) -> Self {
        InMemoryPlanJournal(Rc::new(InMemoryPlans {
            plans: RefCell::default(),
            publisher: PlanEventPublisher::new(clock),
        }))
    }
}

#[async_trait(?Send)]
impl PlanJournal for InMemoryPlanJournal {
    async fn append(&self, input: PlanEventInput) -> Result<PlanEvent> {
        let event = {
            let mut plans = self.0.plans.borrow_mut();
            let list = plans.entry(input.plan_id.clone()).or_default();
            let event = self.0.publisher.stamp(input, list.len() as i64);
            list.push(event.clone());
            event
        };
        self.0.publisher.publish(&event);
        Ok(event)
    }

    async fn read(&self, plan_id: &str) -> Result<Vec<PlanEvent>> {
        Ok(self.0.plans.borrow().get(plan_id).cloned().unwrap_or_default())
    }

    async fn list_plans(&self) -> Result<Vec<String>> {
        Ok(self.0.plans.borrow().keys().cloned().collect())
    }

    fn subscribe(&self, listener: PlanEventListener, plan_id: Option<&str>) -> Subscription {
        self.0.publisher.subscribe(listener, plan_id)
    }
}

/// An event as a journal keeps it: every writer hands over `type, planId, origin, payload`, and the
/// journal adds its own fields after those. A reader gets the order of the schema instead.
pub struct WrittenPlanEvent(pub PlanEvent);

impl Serialize for WrittenPlanEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let WrittenPlanEvent(event) = self;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", event.event_type().as_str())?;
        map.serialize_entry("planId", &event.plan_id)?;
        map.serialize_entry("origin", &event.origin)?;
        map.serialize_entry("payload", &event.payload)?;
        map.serialize_entry("id", &event.id)?;
        map.serialize_entry("seq", &event.seq)?;
        map.serialize_entry("at", &event.at)?;
        map.end()
    }
}

impl Sequenced for PlanEvent {
    fn seq(&self) -> i64 {
        self.seq
    }
}

struct JsonlPlans {
    logs: JsonlLogDir,
    publisher: PlanEventPublisher,
}

/// `<dir>/plans/<planId>.jsonl`, one JSON event per line; sequenced on disk by [`JsonlLogDir`].
#[derive(Clone)]
pub struct JsonlPlanJournal(Rc<JsonlPlans>);

impl JsonlPlanJournal {
    pub fn new(dir: &str, clock: Rc<dyn Clock>, logger: Option<Rc<dyn Logger>>) -> Self {
        JsonlPlanJournal(Rc::new(JsonlPlans {
            logs: JsonlLogDir::logged(node_path::join(&[dir, "plans"]), logger),
            publisher: PlanEventPublisher::new(clock),
        }))
    }
}

#[async_trait(?Send)]
impl PlanJournal for JsonlPlanJournal {
    async fn append(&self, input: PlanEventInput) -> Result<PlanEvent> {
        let journal = self.0.clone();
        finish(async move {
            let plan_id = input.plan_id.clone();
            let stamp = |seq| Ok(WrittenPlanEvent(journal.publisher.stamp(input, seq)));
            let WrittenPlanEvent(event) = journal.logs.append(&plan_id, stamp).await?;
            journal.publisher.publish(&event);
            Ok(event)
        })
        .await
    }

    async fn read(&self, plan_id: &str) -> Result<Vec<PlanEvent>> {
        self.0.logs.read(plan_id, parse).await
    }

    async fn list_plans(&self) -> Result<Vec<String>> {
        self.0.logs.keys().await
    }

    fn subscribe(&self, listener: PlanEventListener, plan_id: Option<&str>) -> Subscription {
        self.0.publisher.subscribe(listener, plan_id)
    }
}

#[derive(Clone)]
pub struct PlanStores {
    pub plans: Rc<dyn DocumentStore<Plan>>,
    pub dependencies: Rc<dyn DocumentStore<Dependency>>,
    pub risks: Rc<dyn DocumentStore<Risk>>,
    pub decisions: Rc<dyn DocumentStore<Decision>>,
    pub journal: Rc<dyn PlanJournal>,
}

pub fn file_plan_stores(dir: &str, clock: Option<Rc<dyn Clock>>, logger: Option<Rc<dyn Logger>>) -> PlanStores {
    let file = |name: &str| node_path::join(&[dir, name]);
    PlanStores {
        plans: Rc::new(JsonFileDocumentStore::new(file("plans.json"), parse)),
        dependencies: Rc::new(JsonFileDocumentStore::new(file("dependencies.json"), parse)),
        risks: Rc::new(JsonFileDocumentStore::new(file("risks.json"), parse)),
        decisions: Rc::new(JsonFileDocumentStore::new(file("decisions.json"), parse)),
        journal: Rc::new(JsonlPlanJournal::new(dir, clock.unwrap_or_else(system_clock), logger)),
    }
}

pub fn memory_plan_stores(clock: Option<Rc<dyn Clock>>) -> PlanStores {
    PlanStores {
        plans: Rc::new(InMemoryDocumentStore::new()),
        dependencies: Rc::new(InMemoryDocumentStore::new()),
        risks: Rc::new(InMemoryDocumentStore::new()),
        decisions: Rc::new(InMemoryDocumentStore::new()),
        journal: Rc::new(InMemoryPlanJournal::new(clock.unwrap_or_else(system_clock))),
    }
}
