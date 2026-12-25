//! Recorded records for the lifecycle bus tests (#1932) and stores that hold them.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Listeners, OrreryError, Result, Subscription, json};
use orrery_js::json::{from_value, to_value};
use orrery_store::{
    EventFilter, EventListener, EventRange, EventStore, MemoryAppendOptions, MemoryEvent, MemoryEventInput,
    MemoryJournal, MemoryState, MemoryUsageLog, OrreryEvent, OrreryEventInput, PlanEvent, PlanEventInput,
    PlanEventListener, PlanJournal, UniqueAppend,
};

pub const RUN: &str = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0V";
pub const STEP: &str = "step_01JF8Z7A1B2C3D4E5F6G7H8J9K";

/// A time `seconds` after a fixed start, as Orrery's clock spells it.
pub fn at(seconds: i64) -> String {
    let start = orrery_js::date::parse("2026-12-10T21:00:00.000Z").unwrap();
    orrery_js::date::to_iso_string(start + seconds * 1000)
}

/// `bodies` as run `run_id`'s log from seq 0, one second apart.
pub fn run_log(run_id: &str, bodies: &[Json]) -> Vec<Json> {
    (0i64..)
        .zip(bodies)
        .map(|(seq, body)| {
            json!({
                "id": format!("evt_{seq:04}"),
                "seq": seq,
                "runId": run_id,
                "at": at(seq),
                "type": body["type"],
                "payload": body["payload"],
            })
        })
        .collect()
}

/// A run log with every kind of record the bus maps, in an order a run could write them: the one that
/// is recorded with what the TypeScript makes of it.
pub fn full_run_log(run_id: &str) -> Vec<Json> {
    let vectors = orrery_vectors::load("lifecycle/mapping.run");
    let case = vectors.cases().iter().find(|case| case.name == "a whole run").unwrap();
    let mut records: Vec<Json> = from_value(case.input::<Json>()["records"].clone()).unwrap();
    for record in &mut records {
        record["runId"] = json!(run_id);
    }
    records
}

pub fn memory_entry(id: &str, status: &str) -> Json {
    json!({
        "id": id,
        "kind": "convention",
        "owner": { "kind": "shared" },
        "place": { "kind": "project", "workspace": "ws" },
        "text": "Run the tests before review",
        "sources": [{ "kind": "statement", "ref": "owner" }],
        "trust": "stated",
        "level": "L2",
        "status": status,
        "visibility": "private",
        "validFrom": at(0),
        "supersedes": [],
        "copies": [],
        "origin": { "kind": "person", "actor": "owner" },
        "createdAt": at(0),
        "updatedAt": at(0),
    })
}

/// An event store in memory: what a test appends is what it reads, and listeners hear of it after.
#[derive(Default)]
pub struct Events {
    runs: RefCell<BTreeMap<String, Vec<OrreryEvent>>>,
    listeners: Listeners<OrreryEvent>,
}

impl Events {
    pub fn add(&self, record: &Json) {
        let run_id = record["runId"].as_str().unwrap().to_owned();
        let event = OrreryEvent(record.clone());
        self.runs.borrow_mut().entry(run_id).or_default().push(event.clone());
        self.listeners.emit(&event);
    }

    pub fn add_all(&self, records: &[Json]) {
        for record in records {
            self.add(record);
        }
    }
}

fn seq(event: &Json) -> i64 {
    event["seq"].as_i64().unwrap()
}

#[async_trait(?Send)]
impl EventStore for Events {
    async fn append(&self, _input: OrreryEventInput) -> Result<OrreryEvent> {
        Err(OrreryError::plain("the tests add whole records"))
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        tokio::task::yield_now().await;
        Ok(self.runs.borrow().get(run_id).cloned().unwrap_or_default())
    }

    async fn read_types(&self, run_id: &str, types: &[&str]) -> Result<Vec<OrreryEvent>> {
        let events = self.read(run_id).await?;
        Ok(events
            .into_iter()
            .filter(|event| types.contains(&event.0["type"].as_str().unwrap()))
            .collect())
    }

    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        let events = self.read(run_id).await?;
        let after = range.after.unwrap_or(-1);
        Ok(events.into_iter().filter(|event| seq(&event.0) > after).collect())
    }

    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        Ok(self.read(run_id).await?.last().map(|event| seq(&event.0)))
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        Ok(self.runs.borrow().keys().cloned().collect())
    }

    fn subscribe(&self, listener: EventListener, _filter: EventFilter) -> Subscription {
        self.listeners.subscribe(move |event| listener(event))
    }
}

/// A plan journal in memory.
#[derive(Default)]
pub struct Plans {
    records: RefCell<Vec<PlanEvent>>,
    listeners: Listeners<PlanEvent>,
}

#[async_trait(?Send)]
impl PlanJournal for Plans {
    async fn append(&self, input: PlanEventInput) -> Result<PlanEvent> {
        let mut record = to_value(&input);
        let seq = self.records.borrow().len() as i64;
        record["id"] = json!(format!("pev_{seq}"));
        record["seq"] = json!(seq);
        record["at"] = json!(at(seq));
        let event = PlanEvent(record);
        self.records.borrow_mut().push(event.clone());
        self.listeners.emit(&event);
        Ok(event)
    }

    async fn read(&self, plan_id: &str) -> Result<Vec<PlanEvent>> {
        let records = self.records.borrow().clone();
        Ok(records
            .into_iter()
            .filter(|event| event.0["planId"] == plan_id)
            .collect())
    }

    async fn list_plans(&self) -> Result<Vec<String>> {
        Err(OrreryError::plain("not used"))
    }

    fn subscribe(&self, listener: PlanEventListener, _plan_id: Option<&str>) -> Subscription {
        self.listeners.subscribe(move |event| listener(event))
    }
}

/// Memory journals in memory.
#[derive(Default)]
pub struct Memories(RefCell<BTreeMap<String, Vec<MemoryEvent>>>);

impl Memories {
    pub fn add(&self, journal_id: &str, kind: &str, payload: Json) {
        let mut journals = self.0.borrow_mut();
        let journal = journals.entry(journal_id.to_owned()).or_default();
        let seq = journal.len() as i64;
        journal.push(MemoryEvent(json!({
            "id": format!("mev_{seq}"),
            "seq": seq,
            "at": at(seq),
            "type": kind,
            "origin": { "kind": "person", "actor": "owner" },
            "payload": payload,
        })));
    }
}

#[async_trait(?Send)]
impl MemoryJournal for Memories {
    async fn append(&self, _: &str, _: MemoryEventInput, _: MemoryAppendOptions) -> Result<MemoryEvent> {
        Err(OrreryError::plain("the tests add whole records"))
    }

    async fn append_consolidation(
        &self,
        _: &str,
        _: MemoryEventInput,
        _: MemoryAppendOptions,
    ) -> Result<UniqueAppend<MemoryEvent>> {
        Err(OrreryError::plain("not used"))
    }

    async fn read(&self, journal_id: &str) -> Result<Vec<MemoryEvent>> {
        tokio::task::yield_now().await;
        Ok(self.0.borrow().get(journal_id).cloned().unwrap_or_default())
    }

    async fn state(&self, _: &str) -> Result<MemoryState> {
        Err(OrreryError::plain("not used"))
    }

    async fn list(&self) -> Result<Vec<String>> {
        Ok(self.0.borrow().keys().cloned().collect())
    }

    async fn purge(&self, _: &str, _: &str) -> Result<usize> {
        Err(OrreryError::plain("not used"))
    }

    fn usage(&self) -> Rc<dyn MemoryUsageLog> {
        unreachable!("not used")
    }
}
