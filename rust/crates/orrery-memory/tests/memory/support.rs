//! What the memory tests run over: stores with an owner's and a client's runs, and a journal whose
//! writes a test can delay or fail.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{Clock, LocalBoxFuture, OrreryError, Result, json};
use orrery_core::memory::{MemoryPromotionSettings, memory_session_place};
use orrery_core::memory::{MemorySessionPlace, MemoryState};
use orrery_memory::*;
use orrery_model::*;
use orrery_schema::Parse;
use orrery_store::*;
use serde_json::Value;

pub const OWNER: &str = "local-owner";
pub const WORKSPACE: &str = "0b8d5c2e-5a3f-4c4e-9f1a-2d6b7e8c9a01";

pub fn actor(principal: &str) -> MutationActor {
    MutationActor {
        principal_id: principal.to_owned(),
        credential_id: Some(format!("cred-{principal}")),
        via: None,
    }
}

pub fn owner() -> MutationActor {
    actor(OWNER)
}

/// A bounded client: nobody to project memory.
pub fn client() -> MutationActor {
    actor("adapter-bot")
}

pub fn place() -> MemorySessionPlace {
    memory_session_place(WORKSPACE, None)
}

/// `daemonOwnerPeople`: every actor whose principal is in the list is the owner; every other is nobody.
pub struct OwnerPeople {
    pub owner: &'static str,
    pub principals: Vec<&'static str>,
}

impl MemoryPeople for OwnerPeople {
    fn person_for(&self, actor: &MutationActor) -> Option<String> {
        let own = self.principals.contains(&actor.principal_id.as_str());
        own.then(|| self.owner.to_owned())
    }
}

pub fn people(owner: &'static str, principals: &[&'static str]) -> Rc<dyn MemoryPeople> {
    let principals = principals.to_vec();
    Rc::new(OwnerPeople { owner, principals })
}

/// A time that moves only when a test moves it.
pub struct TestClock(pub Cell<i64>);

impl TestClock {
    pub fn at(time: &str) -> Rc<Self> {
        Rc::new(TestClock(Cell::new(orrery_js::date::parse(time).unwrap())))
    }
    pub fn add(&self, ms: i64) {
        self.0.set(self.0.get() + ms);
    }
}

impl Clock for TestClock {
    fn now(&self) -> i64 {
        self.0.get()
    }
}

/// A journal that asks `before_append` before each write and `after_append` once it landed, and
/// fails its next purge or every read when told to.
pub struct Journal {
    pub inner: Rc<dyn MemoryJournal>,
    pub before_append: RefCell<Option<AroundAppend>>,
    pub after_append: RefCell<Option<AroundAppend>>,
    pub fail_reads: Cell<bool>,
    pub fail_purge: Cell<bool>,
    /// Counters in place of the journal's own.
    pub usage: RefCell<Option<Rc<dyn MemoryUsageLog>>>,
}

pub type AroundAppend = Rc<dyn Fn(&MemoryEventInput) -> LocalBoxFuture<'static, Result<()>>>;

impl Journal {
    pub fn over(inner: Rc<dyn MemoryJournal>) -> Rc<Self> {
        Rc::new(Journal {
            inner,
            before_append: RefCell::default(),
            after_append: RefCell::default(),
            fail_reads: Cell::new(false),
            fail_purge: Cell::new(false),
            usage: RefCell::default(),
        })
    }

    async fn before(&self, input: &MemoryEventInput) -> Result<()> {
        let before = self.before_append.borrow().clone();
        match before {
            Some(before) => before(input).await,
            None => Ok(()),
        }
    }
}

#[async_trait(?Send)]
impl MemoryJournal for Journal {
    async fn append(&self, id: &str, input: MemoryEventInput, options: MemoryAppendOptions) -> Result<MemoryEvent> {
        self.before(&input).await?;
        let event = self.inner.append(id, input.clone(), options).await?;
        let after = self.after_append.borrow().clone();
        if let Some(after) = after {
            after(&input).await?;
        }
        Ok(event)
    }
    async fn append_consolidation(
        &self,
        id: &str,
        input: MemoryEventInput,
        options: MemoryAppendOptions,
    ) -> Result<UniqueAppend<MemoryEvent>> {
        self.before(&input).await?;
        self.inner.append_consolidation(id, input, options).await
    }
    async fn read(&self, id: &str) -> Result<Vec<MemoryEvent>> {
        if self.fail_reads.get() {
            return Err(OrreryError::plain("journal gone"));
        }
        self.inner.read(id).await
    }
    async fn state(&self, id: &str) -> Result<MemoryState> {
        self.inner.state(id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.inner.list().await
    }
    async fn purge(&self, id: &str, entry_id: &str) -> Result<usize> {
        if self.fail_purge.take() {
            return Err(OrreryError::plain("disk went away"));
        }
        self.inner.purge(id, entry_id).await
    }
    fn usage(&self) -> Rc<dyn MemoryUsageLog> {
        let usage = self.usage.borrow().clone();
        usage.unwrap_or_else(|| self.inner.usage())
    }
}

/// The stores' memory journal.
pub fn journal(stores: &Stores) -> Rc<dyn MemoryJournal> {
    stores.memory.clone().unwrap()
}

/// The options of a service over `stores`, for the owner.
pub fn options(stores: &Stores) -> MemoryServiceOptions {
    MemoryServiceOptions {
        events: stores.events.clone(),
        execution: stores.execution.clone(),
        workspace: WORKSPACE.to_owned(),
        repo: None,
        people: people(OWNER, &[OWNER, "local-unauthenticated"]),
        home: None,
        clock: None,
    }
}

pub fn service(stores: &Stores) -> MemoryService {
    MemoryService::new(journal(stores), options(stores)).unwrap()
}

/// What a run's `run.created` says.
#[derive(Default)]
pub struct RunSays {
    /// Sealed: the execution record holds the verified actor, as a daemon-started run's does.
    pub actor: Option<&'static str>,
    /// Named in the public log only: nobody sealed it.
    pub public_actor: Option<&'static str>,
    pub parent: Option<&'static str>,
    pub vars: Option<Value>,
    pub origin: bool,
}

pub async fn run(stores: &Stores, run_id: &str, says: RunSays) {
    let vars = says.vars.unwrap_or_else(|| json!({}));
    if says.actor.is_some() || says.parent.is_some() {
        let inputs = json!({
            "runId": run_id, "workflowId": "wf", "workflowVersion": "1", "vars": vars,
            "sensitiveNames": [], "secrets": [],
        });
        stores
            .execution
            .put_inputs(ExecutionInputs::parse(&inputs).unwrap())
            .await
            .unwrap();
    }
    let mut payload = json!({
        "workflowId": "wf", "workflowVersion": "1", "workspace": { "hostId": "local", "cwd": "/w" }, "vars": vars,
    });
    if let Some(principal) = says.actor.or(says.public_actor) {
        payload["actor"] = orrery_js::json::to_value(&actor(principal));
    }
    if let Some(parent) = says.parent {
        payload["parentRunId"] = json!(parent);
    }
    if says.origin {
        payload["origin"] =
            json!({ "workspaceId": "1a2b3c4d-1a2b-4c3d-8e9f-0a1b2c3d4e5f", "runId": "run_01HZY0000000000000000000AA" });
    }
    append(
        stores,
        json!({ "type": "run.created", "runId": run_id, "payload": payload }),
    )
    .await;
}

/// A run the owner started.
pub async fn owners_run(stores: &Stores, run_id: &str) {
    let actor = Some(OWNER);
    run(
        stores,
        run_id,
        RunSays {
            actor,
            ..RunSays::default()
        },
    )
    .await;
}

/// Append a run event; its id.
pub async fn append(stores: &Stores, event: Value) -> String {
    let event: OrreryEventInput = serde_json::from_value(event).unwrap();
    stores.events.append(event).await.unwrap().id
}

/// Append to the workspace's memory journal without the service.
pub async fn journaled(journal: &Rc<dyn MemoryJournal>, event: Value) -> Result<MemoryEvent> {
    let event: MemoryEventInput = serde_json::from_value(event).unwrap();
    journal.append(WORKSPACE, event, MemoryAppendOptions::default()).await
}

pub fn project() -> MemoryPlace {
    let workspace = WORKSPACE.to_owned();
    MemoryPlaceProject { workspace }.into()
}

/// A shared preference in this project.
pub fn note(text: &str) -> MemoryWrite {
    MemoryWrite::new(MemoryKind::Preference, text, project())
}

pub fn none() -> MemoryAppendOptions {
    MemoryAppendOptions::default()
}

pub fn secrets(values: &[&str]) -> MemoryAppendOptions {
    let secrets = values.iter().map(|value| json!(value)).collect();
    MemoryAppendOptions { secrets, guard: None }
}

/// The reason of a refusal, or its code.
#[track_caller]
pub fn reason<T>(result: Result<T>) -> String {
    let error = result.err().expect("a refusal");
    let reason = error
        .detail("reason")
        .and_then(|reason| reason.as_str().map(str::to_owned));
    reason.unwrap_or_else(|| error.code().as_str().to_owned())
}

pub fn message<T>(result: Result<T>) -> String {
    result.err().expect("a failure").message().to_owned()
}

/// `JSON.stringify(entries)`
pub fn told_as_text(entries: &[Arc<MemoryEntry>]) -> String {
    let entries: Vec<_> = entries.iter().map(|entry| &**entry).collect();
    orrery_js::json::stringify(&entries)
}

/// Everything the workspace journal holds, as text.
pub async fn stored(journal: &Rc<dyn MemoryJournal>) -> String {
    orrery_js::json::stringify(&journal.read(WORKSPACE).await.unwrap())
}

/// `MEMORY_PROMOTION_DEFAULTS`
pub fn promotion() -> MemoryPromotionSettings {
    MemoryPromotionSettings::default()
}
