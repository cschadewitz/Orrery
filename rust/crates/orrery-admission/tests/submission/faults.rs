//! Stores that fail, or let a test do something, at one chosen read or write.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, LocalBoxFuture, OrreryError, Result, Subscription};
use orrery_model::{OrreryEvent, OrreryEventInput};
use orrery_plan::{Admission, AdmissionStore};
use orrery_store::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum When {
    Before,
    After,
}

/// Says whether a write fails now, before or after it reached the store.
type OnPut<T> = Rc<dyn Fn(&T, When) -> bool>;
/// Goes between a read and whoever asked for it.
type OnGet = Box<dyn FnOnce() -> LocalBoxFuture<'static, ()>>;

pub fn fault() -> OrreryError {
    OrreryError::plain("secret failure details")
}

pub struct Documents<T> {
    own: Rc<dyn DocumentStore<T>>,
    on_put: RefCell<Option<OnPut<T>>>,
    on_get: RefCell<Option<OnGet>>,
}

impl<T: Document> Documents<T> {
    pub fn over(own: Rc<dyn DocumentStore<T>>) -> Rc<Self> {
        Rc::new(Documents {
            own,
            on_put: RefCell::new(None),
            on_get: RefCell::new(None),
        })
    }

    pub fn fail_put(&self, fails: impl Fn(&T, When) -> bool + 'static) {
        self.on_put.replace(Some(Rc::new(fails)));
    }

    /// Fail the next write alone.
    pub fn fail_next_put(&self, at: When) {
        let left = Cell::new(true);
        self.fail_put(move |_, when| when == at && left.take());
    }

    /// Run `work` after the next read took its document and before the reader has it.
    pub fn before_next_answer(&self, work: impl FnOnce() -> LocalBoxFuture<'static, ()> + 'static) {
        self.on_get.replace(Some(Box::new(work)));
    }

    pub fn mend(&self) {
        self.on_put.replace(None);
    }
}

#[async_trait(?Send)]
impl<T: Document + Clone> DocumentStore<T> for Documents<T> {
    async fn get(&self, id: &str) -> Result<Option<T>> {
        let found = self.own.get(id).await?;
        let work = self.on_get.take();
        if let Some(work) = work {
            work().await;
        }
        Ok(found)
    }

    async fn put(&self, doc: T) -> Result<()> {
        let fails = self.on_put.borrow().clone().unwrap_or_else(|| Rc::new(|_, _| false));
        if fails(&doc, When::Before) {
            return Err(fault());
        }
        self.own.put(doc.clone()).await?;
        if fails(&doc, When::After) { Err(fault()) } else { Ok(()) }
    }

    async fn put_many(&self, docs: Vec<T>) -> Result<()> {
        self.own.put_many(docs).await
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.own.delete(id).await
    }

    async fn list(&self) -> Result<Vec<T>> {
        self.own.list().await
    }
}

pub struct Admissions {
    own: Rc<dyn AdmissionStore>,
    pub documents: Rc<Documents<Admission>>,
    records: Rc<dyn DocumentStore<Admission>>,
}

impl Admissions {
    pub fn over(own: Rc<dyn AdmissionStore>) -> Rc<Self> {
        let documents = Documents::over(own.records().clone());
        Rc::new(Admissions {
            own,
            records: documents.clone(),
            documents,
        })
    }
}

#[async_trait(?Send)]
impl AdmissionStore for Admissions {
    fn records(&self) -> &Rc<dyn DocumentStore<Admission>> {
        &self.records
    }

    async fn lock(&self, id: &str, action: orrery_base::Work<'_>) -> Result<()> {
        self.own.lock(id, action).await
    }
}

pub struct Events {
    own: Rc<dyn EventStore>,
    pub unreadable: Cell<bool>,
    /// How often the runs were listed.
    pub listed: Cell<usize>,
}

impl Events {
    pub fn over(own: Rc<dyn EventStore>) -> Rc<Self> {
        Rc::new(Events {
            own,
            unreadable: Cell::new(false),
            listed: Cell::new(0),
        })
    }
}

#[async_trait(?Send)]
impl EventStore for Events {
    fn protects(&self) -> bool {
        self.own.protects()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.own.event_sync()
    }
    fn journal(&self) -> Option<&dyn EventJournal> {
        self.own.journal()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.own.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.own.read(run_id).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        if self.unreadable.get() {
            return Err(OrreryError::plain("unreadable log"));
        }
        self.own.read_range(run_id, range).await
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.own.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.listed.set(self.listed.get() + 1);
        self.own.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.own.subscribe(listener, filter)
    }
}

pub struct Execution {
    own: Rc<dyn ExecutionStore>,
    /// The next write of a run's inputs fails.
    pub fail_next_inputs: Cell<bool>,
    /// No run has inputs.
    pub hide_inputs: Cell<bool>,
}

impl Execution {
    pub fn over(own: Rc<dyn ExecutionStore>) -> Rc<Self> {
        Rc::new(Execution {
            own,
            fail_next_inputs: Cell::new(false),
            hide_inputs: Cell::new(false),
        })
    }
}

#[async_trait(?Send)]
impl ExecutionStore for Execution {
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        self.own.get_generation(id).await
    }
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.own.put_generation(id, snapshot).await
    }
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        if self.hide_inputs.get() {
            return Ok(None);
        }
        self.own.get_inputs(run_id).await
    }
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        if self.fail_next_inputs.take() {
            return Err(fault());
        }
        self.own.put_inputs(inputs).await
    }
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        self.own.add_sensitivity(run_id, sensitivity).await
    }
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        self.own.get_payload(run_id, r#ref, r#type).await
    }
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        self.own.get_payloads(references).await
    }
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.own.put_payload(r#ref, input).await
    }
}
