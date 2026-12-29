//! A container step whose child was answered while a sibling still worked goes on by itself (#2599). From
//! packages/engine/test/parked-parent-2599.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Promise, Resolver, Result, Subscription, spawn};
use orrery_model::{HumanInputRequest, OrreryEvent, OrreryEventInput, OrreryEventType, RunState, RunStatus};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{AnswerInput, Orchestrator as _, OrchestratorControl as _};
use orrery_store::{EventFilter, EventListener, EventStore, Stores, memory_stores};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use crate::support::{Custom, Engine, completed, executors, workflow};

fn fan(branches: &[String]) -> String {
    format!(
        "
id: fan
name: fan
start: s
nodes:
  s: {{ type: start }}
  both:
    type: parallel
    branches:{}
  e: {{ type: end }}
edges: [{{ from: s, to: both }}, {{ from: both, to: e }}]
",
        branches.concat()
    )
}

fn gate(key: &str) -> String {
    format!(
        r#"
      {key}:
        graph:
          start: s
          nodes: {{ s: {{ type: start }}, ask: {{ type: gate, question: "{key}?" }}, e: {{ type: end }} }}
          edges: [{{ from: s, to: ask }}, {{ from: ask, to: e }}]"#
    )
}

fn work() -> String {
    r#"
      work:
        graph:
          start: s
          nodes: { s: { type: start }, w: { type: "custom:work" }, e: { type: end } }
          edges: [{ from: s, to: w }, { from: w, to: e }]"#
        .to_owned()
}

/// The run's log, which holds a child's last write until its parent has parked.
struct ChildEndsLast {
    inner: Rc<dyn EventStore>,
    parent: RefCell<String>,
    child: RefCell<String>,
    parent_parked: Promise<()>,
    parked: Resolver<()>,
}

impl ChildEndsLast {
    fn over(inner: Rc<dyn EventStore>) -> Rc<Self> {
        let (parent_parked, parked) = Promise::with_resolver();
        Rc::new(ChildEndsLast {
            inner,
            parent: RefCell::default(),
            child: RefCell::default(),
            parent_parked,
            parked,
        })
    }
}

#[async_trait(?Send)]
impl EventStore for ChildEndsLast {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let (kind, run_id) = (input.event_type(), input.run_id.clone());
        if kind == OrreryEventType::RunCompleted && run_id == *self.child.borrow() {
            self.parent_parked.clone().await;
        }
        let written = self.inner.append(input).await?;
        if kind == OrreryEventType::RunPaused && run_id == *self.parent.borrow() {
            let parked = self.parked.clone();
            spawn(async move {
                sleep(Duration::from_millis(30)).await;
                parked.resolve(());
            });
        }
        Ok(written)
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.inner.read(run_id).await
    }

    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.inner.last_seq(run_id).await
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

struct Lab {
    engine: Engine,
    /// Lets the branch that works end.
    finish: Resolver<()>,
    worked: Rc<Cell<usize>>,
}

impl Lab {
    fn new(source: &str, stores: Stores) -> Self {
        let (working, finish) = Promise::<()>::with_resolver();
        let worked = Rc::new(Cell::new(0));
        let counted = worked.clone();
        let custom = Custom::new("custom:work", move |_| {
            counted.set(counted.get() + 1);
            let working = working.clone();
            async move {
                working.await;
                Ok(completed())
            }
        });
        let engine = Engine::with([workflow(source)], |options| {
            options.stores = stores;
            options.executors = Some(executors([custom]));
            options.human_input = Some(Rc::new(PausingHumanInput));
        });
        Lab { engine, finish, worked }
    }

    fn run(&self, run_id: &str) -> Promise<Result<RunState>> {
        let (orchestrator, run_id) = (self.engine.orchestrator.clone(), run_id.to_owned());
        Promise::spawn(async move { orchestrator.run(&run_id).await })
    }

    fn resume(&self, run_id: &str) -> Promise<Result<RunState>> {
        let (orchestrator, run_id) = (self.engine.orchestrator.clone(), run_id.to_owned());
        Promise::spawn(async move { orchestrator.resume(&run_id).await })
    }

    /// The open question with this text, once the run that asks it has parked.
    async fn question(&self, text: &str) -> HumanInputRequest {
        let orchestrator = &self.engine.orchestrator;
        for _ in 0..400 {
            let pending = orchestrator.pending_inputs(None, None).await.unwrap();
            if let Some(found) = pending.into_iter().find(|input| input.question == text) {
                let asking = orchestrator.get_summary(&found.run_id).await.unwrap();
                if asking.status == RunStatus::Paused {
                    return found;
                }
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("'{text}' was never asked");
    }

    async fn approve(&self, request: &HumanInputRequest) {
        let answer = AnswerInput {
            request_id: request.id.clone(),
            answer: "approve".to_owned(),
            ..AnswerInput::default()
        };
        self.engine.orchestrator.answer(answer).await.unwrap();
    }
}

#[track_caller]
fn completed_run(state: &RunState, run_id: &str) {
    let run = &state.run;
    assert_eq!(
        (&*run.id, run.status),
        (run_id, RunStatus::Completed),
        "{:?}",
        run.error
    );
}

// a parent of an answered child

#[test]
fn goes_on_when_the_child_ended_before_the_parent_parked() {
    local(async {
        let lab = Lab::new(&fan(&[gate("ask"), work()]), memory_stores(None));
        let run_id = lab.engine.open("fan").await;
        let done = lab.run(&run_id);
        let asked = lab.question("ask?").await;
        lab.approve(&asked).await;
        completed_run(&lab.resume(&asked.run_id).await.unwrap(), &asked.run_id);
        let parent = lab.engine.orchestrator.get_state(&run_id).await.unwrap();
        assert_eq!(parent.run.status, RunStatus::Running);

        lab.finish.resolve(());
        let state = done.await.unwrap();
        completed_run(&state, &run_id);
        assert_eq!(state.run.outcome.as_ref().unwrap().as_str(), "success");
        // Both children are the ones first started: neither branch ran twice.
        let children: HashSet<_> = state.steps.values().flat_map(|step| &step.child_run_ids).collect();
        assert_eq!(children.len(), 2);
        assert_eq!(lab.worked.get(), 1);
    });
}

#[test]
fn goes_on_when_the_child_ends_after_the_parent_parked() {
    local(async {
        let stores = memory_stores(None);
        let events = ChildEndsLast::over(stores.events.clone());
        let stores = Stores {
            events: events.clone(),
            ..stores
        };
        let lab = Lab::new(&fan(&[gate("ask"), work()]), stores);
        let run_id = lab.engine.open("fan").await;
        events.parent.replace(run_id.clone());
        let first = lab.run(&run_id);
        let asked = lab.question("ask?").await;
        events.child.replace(asked.run_id.clone());
        lab.approve(&asked).await;
        let resumed = lab.resume(&asked.run_id);
        lab.finish.resolve(());
        first.await.unwrap();
        let state = resumed.await.unwrap();
        completed_run(&state, &run_id);
        assert_eq!(state.run.outcome.unwrap().as_str(), "success");
    });
}

#[test]
fn still_waits_for_another_branchs_question() {
    local(async {
        let lab = Lab::new(&fan(&[gate("one"), gate("two"), work()]), memory_stores(None));
        let run_id = lab.engine.open("fan").await;
        let done = lab.run(&run_id);
        let one = lab.question("one?").await;
        lab.question("two?").await;
        lab.approve(&one).await;
        lab.resume(&one.run_id).await.unwrap();
        lab.finish.resolve(());
        assert_eq!(done.await.unwrap().run.status, RunStatus::Paused);
        let two = lab.question("two?").await;
        let orchestrator = &lab.engine.orchestrator;
        let pending = orchestrator.pending_inputs(Some(&run_id), None).await.unwrap();
        assert_eq!(pending.len(), 1);
        lab.approve(&two).await;
        completed_run(&lab.resume(&two.run_id).await.unwrap(), &run_id);
    });
}
