//! Persisted human input: pausing parks a run (and its parents), `answer` and `resume` continue it.
//! From packages/engine/test/human-input.test.ts. Its last test, about an agent's permission ask, is
//! in crates/orrery-run/src/human_input/tests.rs: it needs no orchestrator.

use std::cell::{OnceCell, RefCell};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, FakeClock, Promise, Result, Work, json};
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::to_value;
use orrery_model::{
    HumanAnswered, HumanInputRequest, OrreryEventPayload, OrreryEventType, RunOutcome, RunState, RunStatus,
};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{AnswerInput, Orchestrator as _, OrchestratorControl as _};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{EventFilter, EventStore, Lease, LeaseRequest, LeaseStore, Stores, file_stores, memory_stores};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::{Engine, workflow};

const GATED: &str = r#"
id: gated
name: gated
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [ship, hold] }
  shipped: { type: end }
  held: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: "choice == 'ship'" }
  - { from: gate, to: held }
"#;

/// An orchestrator that parks a run at each question.
struct Desk {
    engine: Engine,
    orchestrator: Rc<Orchestrator>,
}

impl Desk {
    fn new(sources: &[&str]) -> Self {
        Self::over(sources, memory_stores(None), &FakeClock::new())
    }

    fn over(sources: &[&str], stores: Stores, clock: &FakeClock) -> Self {
        let engine = Engine::with(sources.iter().map(|source| workflow(source)), |options| {
            options.stores = stores;
            options.clock = Some(Rc::new(clock.clone()));
            options.human_input = Some(Rc::new(PausingHumanInput));
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
        });
        let orchestrator = engine.orchestrator.clone();
        Desk { engine, orchestrator }
    }

    fn stores(&self) -> &Stores {
        self.orchestrator.stores()
    }

    async fn run(&self, workflow_id: &str) -> RunState {
        self.engine.start_and_run(workflow_id, json!({})).await
    }

    async fn resume(&self, run_id: &str) -> RunState {
        self.orchestrator.resume(run_id).await.unwrap()
    }

    async fn state(&self, run_id: &str) -> RunState {
        self.orchestrator.get_state(run_id).await.unwrap()
    }

    async fn pending(&self, run_id: Option<&str>) -> Vec<HumanInputRequest> {
        self.orchestrator.pending_inputs(run_id, None).await.unwrap()
    }

    /// The one question that the run and its descendants wait on.
    async fn question(&self, run_id: &str) -> HumanInputRequest {
        let [request] = self.pending(Some(run_id)).await.try_into().unwrap();
        request
    }

    async fn answer(&self, request_id: &str, answer: &str, run_id: Option<&str>) -> Result<HumanInputRequest> {
        let input = AnswerInput {
            request_id: request_id.to_owned(),
            answer: answer.to_owned(),
            run_id: run_id.map(str::to_owned),
            ..AnswerInput::default()
        };
        self.orchestrator.answer(input).await
    }

    async fn accept(&self, request_id: &str, answer: &str) -> HumanInputRequest {
        self.answer(request_id, answer, None).await.unwrap()
    }

    /// The answer is refused with a message that has `why` in it.
    #[track_caller]
    fn refuses(&self, request_id: &str, answer: &str, why: &str) -> impl Future<Output = ()> {
        let caller = std::panic::Location::caller();
        async move {
            let refused = self.answer(request_id, answer, None).await.unwrap_err();
            let message = refused.message();
            assert!(message.contains(why), "{message:?} at {caller}");
        }
    }

    /// The answers in the run's log.
    async fn answered(&self, run_id: &str) -> Vec<HumanAnswered> {
        let events = self.stores().events.read(run_id).await.unwrap().into_iter();
        let answers = events.filter_map(|event| match event.payload {
            OrreryEventPayload::HumanAnswered(answered) => Some(answered),
            _ => None,
        });
        answers.collect()
    }

    async fn cancel(&self, run_id: &str) {
        cancel(&self.orchestrator, run_id).await.unwrap();
    }
}

/// `orchestrator.cancel(runId, "changed my mind")`, not waited for.
fn cancel(orchestrator: &Rc<Orchestrator>, run_id: &str) -> Promise<Result<()>> {
    let (orchestrator, run_id) = (orchestrator.clone(), run_id.to_owned());
    let reason = Some("changed my mind".to_owned());
    Promise::start(async move { orchestrator.cancel(&run_id, reason, None, None).await })
}

/// `nodeId:status` of every step.
fn nodes(state: &RunState) -> Vec<String> {
    let steps = state.step_order.iter().map(|id| &state.steps[id]);
    steps
        .map(|step| format!("{}:{}", step.node_id, step.status.as_str()))
        .collect()
}

/// The child runs of a step, sorted.
fn children(state: &RunState, index: usize) -> Vec<String> {
    let mut children = state.steps[&state.step_order[index]].child_run_ids.clone();
    children.sort();
    children
}

/// Where a store is kept. Each `open` is what another process would open.
enum Storage {
    Memory(Box<Stores>),
    Files(TempWorkspace),
}

impl Storage {
    fn memory() -> Self {
        Storage::Memory(Box::new(memory_stores(None)))
    }

    fn files() -> Self {
        Storage::Files(TempWorkspace::new())
    }

    fn open(&self) -> Stores {
        match self {
            Storage::Memory(stores) => Stores::clone(stores),
            Storage::Files(dir) => file_stores(dir.path().to_str().unwrap(), None, None).unwrap(),
        }
    }
}

/// This exercises the durable workflow gate, never a recovered ACP callback.
fn outlives_a_turn_deadline_and_its_interpreter(storage: &Storage) {
    local(async {
        let clock = FakeClock::new();
        let first = Desk::over(&[GATED], storage.open(), &clock);
        let parked = first.run("gated").await;
        let run_id = &parked.run.id;
        let request = first.question(run_id).await;
        clock.advance(31 * 60_000);
        let next = Desk::over(&[GATED], storage.open(), &clock);
        assert_eq!(next.question(run_id).await.id, request.id);
        next.answer(&request.id, "ship", Some(run_id)).await.unwrap();
        assert_eq!(next.resume(run_id).await.run.outcome, Some(RunOutcome::Success));
    });
}

#[test]
fn in_memory_a_workflow_gate_survives_more_than_one_agent_turn_deadline_and_a_new_interpreter() {
    outlives_a_turn_deadline_and_its_interpreter(&Storage::memory());
}

#[test]
fn in_files_a_workflow_gate_survives_more_than_one_agent_turn_deadline_and_a_new_interpreter() {
    outlives_a_turn_deadline_and_its_interpreter(&Storage::files());
}

fn accepts_one_of_two_conflicting_answers(storage: &Storage) {
    local(async {
        let first = Desk::over(&[GATED], storage.open(), &FakeClock::new());
        let second = Desk::over(&[GATED], storage.open(), &FakeClock::new());
        let parked = first.run("gated").await;
        let run_id = &parked.run.id;
        let pending = first.question(run_id).await;
        let (held, shipped) = tokio::join!(
            first.answer(&pending.id, "hold", Some(run_id)),
            second.answer(&pending.id, "ship", Some(run_id)),
        );
        let won = [held, shipped].iter().filter(|answer| answer.is_ok()).count();
        assert_eq!(won, 1);
        let [accepted] = first.answered(run_id).await.try_into().unwrap();
        let choice = &*accepted.answer;
        let done = second.resume(run_id).await;
        let outcome = if choice == "ship" {
            RunOutcome::Success
        } else {
            RunOutcome::Failure
        };
        assert_eq!(done.run.outcome, Some(outcome));
        let late = first.answer(&pending.id, choice, Some(run_id)).await.unwrap_err();
        assert_eq!(*late.code(), ErrorCode::RunState);
    });
}

#[test]
fn in_memory_concurrent_conflicting_answers_from_separate_interpreters_accept_exactly_one() {
    accepts_one_of_two_conflicting_answers(&Storage::memory());
}

#[test]
fn in_files_concurrent_conflicting_answers_from_separate_interpreters_accept_exactly_one() {
    accepts_one_of_two_conflicting_answers(&Storage::files());
}

#[test]
fn parks_the_run_at_a_gate_records_the_answer_in_the_log_and_resumes_as_a_new_attempt() {
    local(async {
        let desk = Desk::new(&[GATED]);
        let parked = desk.run("gated").await;
        let run_id = &parked.run.id;
        assert_eq!(parked.run.status, RunStatus::Paused);
        assert_eq!(nodes(&parked), ["s:completed", "gate:waiting"]);

        let [pending] = desk.pending(None).await.try_into().unwrap();
        // A workflow declares gate options as words; they are stored as options whose id is that word.
        assert_includes(
            &pending,
            json!({
                "runId": run_id,
                "question": "Ship it?",
                "options": [{ "id": "ship", "label": "ship" }, { "id": "hold", "label": "hold" }],
            }),
        );

        desk.refuses("hi_nope", "ship", "no pending human input").await;
        desk.refuses(&pending.id, "maybe", "not one of: ship, hold").await;

        let answered = desk.accept(&pending.id, "ship").await;
        assert_eq!(answered.answer.as_deref(), Some("ship"));
        assert_eq!(desk.pending(Some(run_id)).await, []);
        desk.refuses(&pending.id, "ship", "no pending human input").await;

        let done = desk.resume(run_id).await;
        assert_eq!(done.run.status, RunStatus::Completed);
        assert_eq!(done.run.outcome, Some(RunOutcome::Success));
        assert_eq!(
            nodes(&done),
            ["s:completed", "gate:cancelled", "gate:completed", "shipped:completed"]
        );
        let gate = &done.steps[&done.step_order[2]];
        assert_eq!(gate.result.as_ref().unwrap().choice.as_deref(), Some("ship"));
        // One request in total: the re-attempted gate reused the recorded answer instead of asking again.
        assert_eq!(done.human_inputs.len(), 1);
        let types = desk.engine.types(run_id).await;
        assert!(types.contains(&"run.paused"));
        assert!(types.contains(&"run.resumed"));
        assert_eq!(types.iter().filter(|kind| **kind == "human.requested").count(), 1);
    });
}

#[test]
fn re_parks_with_a_fresh_request_when_resumed_without_an_answer_and_the_stale_one_is_no_longer_pending() {
    local(async {
        let desk = Desk::new(&[GATED]);
        let first = desk.run("gated").await;
        let run_id = &first.run.id;
        let old = desk.question(run_id).await;
        let again = desk.resume(run_id).await;
        assert_eq!(again.run.status, RunStatus::Paused);
        let pending = desk.question(run_id).await;
        assert_ne!(pending.id, old.id);
        desk.refuses(&old.id, "ship", "no pending").await;
        desk.accept(&pending.id, "hold").await;
        let done = desk.resume(run_id).await;
        assert_eq!(done.run.status, RunStatus::Completed);
        assert_eq!(done.run.outcome, Some(RunOutcome::Failure));
    });
}

#[test]
fn works_for_human_sourced_decision_nodes() {
    local(async {
        let desk = Desk::new(&[r#"
id: ask
name: ask
start: s
nodes:
  s: { type: start }
  d: { type: decision, source: { kind: human, question: "Which?" }, options: [a, b] }
  a: { type: end }
  b: { type: end, outcome: failure }
edges:
  - { from: s, to: d }
  - { from: d, to: a, when: "choice == 'a'" }
  - { from: d, to: b }
"#]);
        let parked = desk.run("ask").await;
        assert_eq!(parked.run.status, RunStatus::Paused);
        let request = desk.question(&parked.run.id).await;
        desk.accept(&request.id, "b").await;
        let done = desk.resume(&parked.run.id).await;
        assert_eq!(done.run.outcome, Some(RunOutcome::Failure));
        assert_eq!(
            nodes(&done),
            ["s:completed", "d:cancelled", "d:completed", "b:completed"]
        );
    });
}

#[test]
fn pauses_the_parent_when_children_park_and_re_attaches_to_the_same_children_on_resume() {
    local(async {
        let desk = Desk::new(&[
            GATED,
            r#"
id: parent
name: parent
vars: { items: [1, 2] }
start: s
nodes:
  s: { type: start }
  par:
    type: parallel
    forEach: { items: "vars.items", body: { workflow: gated } }
    concurrency: 2
  e: { type: end }
edges: [{ from: s, to: par }, { from: par, to: e }]
"#,
        ]);
        let parked = desk.run("parent").await;
        let run_id = &parked.run.id;
        assert_eq!(parked.run.status, RunStatus::Paused);
        assert_eq!(nodes(&parked), ["s:completed", "par:waiting"]);
        let spawned = children(&parked, 1);
        assert_eq!(spawned.len(), 2);
        // Own state has no questions; the tree does.
        assert_eq!(desk.pending(None).await.len(), 2);
        let pending = desk.pending(Some(run_id)).await;
        let mut asking = Vec::from_iter(pending.iter().map(|request| request.run_id.clone()));
        asking.sort();
        assert_eq!(asking, spawned);

        desk.accept(&pending[0].id, "ship").await;
        // Resuming from a child climbs to the paused parent, which re-attaches; the other child parks again.
        let again = desk.resume(&pending[0].run_id).await;
        assert_eq!(again.run.status, RunStatus::Paused);
        assert_eq!(nodes(&again), ["s:completed", "par:cancelled", "par:waiting"]);
        assert_eq!(children(&again, 2), spawned);
        let left = desk.question(run_id).await;
        assert_eq!(left.run_id, pending[1].run_id);

        desk.accept(&left.id, "ship").await;
        let done = desk.resume(run_id).await;
        assert_eq!(done.run.status, RunStatus::Completed);
        assert_eq!(done.run.outcome, Some(RunOutcome::Success));
        assert_eq!(children(&done, 3), spawned);
        // No child was re-spawned: the store holds exactly the parent and its two children.
        assert_eq!(desk.orchestrator.list_runs().await.unwrap().len(), 3);
        for child in &spawned {
            assert_eq!(desk.state(child).await.run.status, RunStatus::Completed);
        }
    });
}

#[test]
fn resumes_a_loop_at_the_parked_iteration_without_re_running_finished_ones() {
    local(async {
        let desk = Desk::new(&[
            GATED,
            r#"
id: looped
name: looped
start: s
nodes:
  s: { type: start }
  loop: { type: loop, mode: while, condition: "iteration < 2", body: { workflow: gated } }
  e: { type: end }
edges: [{ from: s, to: loop }, { from: loop, to: e }]
"#,
        ]);
        let mut state = desk.run("looped").await;
        for _ in 0..2 {
            assert_eq!(state.run.status, RunStatus::Paused);
            let pending = desk.question(&state.run.id).await;
            desk.accept(&pending.id, "ship").await;
            state = desk.resume(&state.run.id).await;
        }
        assert_eq!(state.run.status, RunStatus::Completed);
        let looped = &state.steps[&state.step_order[state.step_order.len() - 2]];
        assert_eq!(looped.node_id, "loop");
        let result = looped.result.as_ref().unwrap();
        assert_includes(&result.data, json!({ "iterations": 2, "ok": true }));
        assert_eq!(desk.orchestrator.list_runs().await.unwrap().len(), 3);
    });
}

#[test]
fn cancels_a_parked_run_tree() {
    local(async {
        let desk = Desk::new(&[
            GATED,
            r#"
id: sub
name: sub
start: s
nodes:
  s: { type: start }
  child: { type: subworkflow, workflow: gated }
  e: { type: end }
edges: [{ from: s, to: child }, { from: child, to: e }]
"#,
        ]);
        let parked = desk.run("sub").await;
        assert_eq!(parked.run.status, RunStatus::Paused);
        let pending = desk.question(&parked.run.id).await;
        desk.cancel(&parked.run.id).await;
        assert_eq!(desk.state(&parked.run.id).await.run.status, RunStatus::Cancelled);
        let child = &children(&parked, 1)[0];
        assert_eq!(desk.state(child).await.run.status, RunStatus::Cancelled);
        assert_eq!(desk.pending(None).await, []);
        let late = desk
            .answer(&pending.id, "ship", Some(&pending.run_id))
            .await
            .unwrap_err();
        assert_eq!(*late.code(), ErrorCode::RunState);
    });
}

/// A cancel that a test sends in the middle of something else, once.
#[derive(Clone, Default)]
struct Cancelling(Rc<RefCell<Option<Promise<Result<()>>>>>);

impl Cancelling {
    fn send(&self, orchestrator: &Rc<Orchestrator>, run_id: &str) {
        if self.0.borrow().is_none() {
            let sent = cancel(orchestrator, run_id);
            self.0.replace(Some(sent));
        }
    }

    /// It was sent, and it was answered as done.
    async fn done(&self) {
        let sent = self.0.borrow().clone();
        sent.expect("a cancel").await.unwrap();
    }
}

#[test]
fn cancels_a_run_whose_cancel_arrived_while_it_was_parking_at_its_gate() {
    local(async {
        // #1545: the interpreter has passed its last abort check and is writing `run.paused`; the run is
        // still live, so `cancel` only aborts its context. Nothing reads that abort any more: the run
        // must still end cancelled, not stay parked with the cancel answered as done.
        let desk = Desk::new(&[GATED]);
        let events = &desk.stores().events;
        let cancelling = Cancelling::default();
        let stop = {
            let (orchestrator, cancelling) = (desk.orchestrator.clone(), cancelling.clone());
            let paused = Rc::new(move |event: &orrery_model::OrreryEvent| {
                if event.event_type() == OrreryEventType::RunPaused {
                    cancelling.send(&orchestrator, &event.run_id);
                }
            });
            events.subscribe(paused, EventFilter::default())
        };
        let done = desk.run("gated").await;
        stop.end();
        cancelling.done().await;
        assert_eq!(done.run.status, RunStatus::Cancelled);
        assert_eq!(nodes(&done), ["s:completed", "gate:cancelled"]);
        assert_eq!(desk.pending(None).await, []);
        let types = desk.engine.types(&done.run.id).await;
        assert_eq!(types[types.len() - 2..], ["step.cancelled", "run.cancelled"]);
        let log = events.read(&done.run.id).await.unwrap();
        assert_includes(
            log.last().unwrap(),
            json!({ "payload": { "reason": "changed my mind" } }),
        );
    });
}

/// A lease store that says when a run whose log ends in `run.paused` is about to give its lease back.
struct Releasing {
    inner: Rc<dyn LeaseStore>,
    events: Rc<dyn EventStore>,
    parked: Box<dyn Fn(&str)>,
}

#[async_trait(?Send)]
impl LeaseStore for Releasing {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.inner.clock()
    }

    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.inner.with_ownership(lease, write).await
    }

    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        self.inner.acquire(request).await
    }

    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.inner.renew(lease).await
    }

    async fn release(&self, lease: &Lease) -> Result<()> {
        if let Some(run_id) = lease.resource.strip_prefix("run:") {
            let events = self.events.read(run_id).await?;
            if events.last().map(orrery_model::OrreryEvent::event_type) == Some(OrreryEventType::RunPaused) {
                (self.parked)(run_id);
            }
        }
        self.inner.release(lease).await
    }

    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.get(resource).await
    }

    async fn list(&self) -> Result<Vec<Lease>> {
        self.inner.list().await
    }

    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.inner.force_release(resource).await
    }
}

#[test]
fn cancels_a_run_whose_cancel_arrived_while_its_attachment_was_being_torn_down() {
    local(async {
        // #1545, later still: the run is parked and its interpreter is giving its lease back. Its context
        // has not left `live` yet, so `cancel` aborts it and nothing will read that abort again.
        let inner = memory_stores(None);
        let cancelling = Cancelling::default();
        let cancels: Rc<OnceCell<Weak<Orchestrator>>> = Rc::default();
        let leases = Releasing {
            inner: inner.leases.clone(),
            events: inner.events.clone(),
            parked: {
                let (cancels, cancelling) = (cancels.clone(), cancelling.clone());
                Box::new(move |run_id| {
                    let orchestrator = cancels.get().and_then(Weak::upgrade).unwrap();
                    cancelling.send(&orchestrator, run_id);
                })
            },
        };
        let stores = Stores {
            leases: Rc::new(leases),
            ..inner
        };
        let desk = Desk::over(&[GATED], stores, &FakeClock::new());
        cancels.set(Rc::downgrade(&desk.orchestrator)).unwrap();
        let done = desk.run("gated").await;
        cancelling.done().await;
        assert_eq!(done.run.status, RunStatus::Cancelled);
        assert_eq!(nodes(&done), ["s:completed", "gate:cancelled"]);
        // Once the attachment has settled, a cancel takes the parked-run path, not a stale context.
        let parked = desk.run("gated").await;
        assert_eq!(parked.run.status, RunStatus::Paused);
        desk.cancel(&parked.run.id).await;
        assert_eq!(desk.state(&parked.run.id).await.run.status, RunStatus::Cancelled);
    });
}

#[test]
fn carries_a_workflows_consequence_clauses_and_destructive_flag_through_to_the_answer() {
    local(async {
        // The authoring shape, widened by #247: what a gate *says*, not only what it offers.
        let desk = Desk::new(&[r#"
id: rich
name: rich
start: s
nodes:
  s: { type: start }
  gate:
    type: gate
    question: "Ship it?"
    options:
      - id: ship
        label: "Ship it"
        consequence: "The release goes out to everyone."
      - id: abandon
        label: "Abandon the release"
        consequence: "The run ends and the branch is left where it is."
        destructive: true
  shipped: { type: end }
  gone: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: "choice == 'ship'" }
  - { from: gate, to: gone }
"#]);
        let parked = desk.run("rich").await;
        let request = desk.question(&parked.run.id).await;
        // Workflow -> `human.requested` -> what a card reads, with nothing dropped on the way.
        assert_eq!(
            to_value(&request.options),
            json!([
                { "id": "ship", "label": "Ship it", "consequence": "The release goes out to everyone." },
                {
                    "id": "abandon",
                    "label": "Abandon the release",
                    "consequence": "The run ends and the branch is left where it is.",
                    "destructive": true,
                },
            ])
        );

        // The answer is the id, and a label is never one: #161's safety properties are only real if the
        // two cannot be confused.
        desk.refuses(&request.id, "Ship it", "not one of: ship, abandon").await;
        desk.accept(&request.id, "ship").await;
        let done = desk.resume(&parked.run.id).await;
        assert_eq!(done.run.outcome, Some(RunOutcome::Success));
        // The edge compares the id too, so `when: choice == 'ship'` routed it.
        assert_eq!(
            nodes(&done),
            ["s:completed", "gate:cancelled", "gate:completed", "shipped:completed"]
        );
    });
}

#[test]
fn does_exactly_what_it_did_before_when_the_options_are_bare_words() {
    local(async {
        // #247's compatibility claim. GATED declares `options: [ship, hold]`. Nothing about that workflow
        // changes: the words are the ids, the answer is the word, and the edge still routes on it.
        let desk = Desk::new(&[GATED]);
        let parked = desk.run("gated").await;
        let request = desk.question(&parked.run.id).await;
        // No consequence and no flag invented for an author who wrote neither.
        assert_eq!(
            to_value(&request.options),
            json!([{ "id": "ship", "label": "ship" }, { "id": "hold", "label": "hold" }])
        );
        desk.accept(&request.id, "hold").await;
        let done = desk.resume(&parked.run.id).await;
        assert_eq!(done.run.outcome, Some(RunOutcome::Failure));
    });
}

#[test]
fn records_the_note_beside_the_answer_and_only_when_there_is_one() {
    local(async {
        // #238
        let desk = Desk::new(&[GATED]);
        let parked = desk.run("gated").await;
        let request = desk.question(&parked.run.id).await;
        let answer = AnswerInput {
            request_id: request.id,
            answer: "hold".to_owned(),
            note: Some("the staging soak is still red".to_owned()),
            ..AnswerInput::default()
        };
        desk.orchestrator.answer(answer).await.unwrap();

        let [answered] = desk.answered(&parked.run.id).await.try_into().unwrap();
        assert_includes(
            &answered,
            json!({ "answer": "hold", "note": "the staging soak is still red" }),
        );

        // The run still branches on the answer alone; the note is the record of why.
        let done = desk.resume(&parked.run.id).await;
        assert_eq!(done.run.outcome, Some(RunOutcome::Failure));
    });
}

#[test]
fn writes_no_note_field_at_all_when_none_was_given() {
    local(async {
        let desk = Desk::new(&[GATED]);
        let parked = desk.run("gated").await;
        let request = desk.question(&parked.run.id).await;
        desk.accept(&request.id, "ship").await;
        let [answered] = desk.answered(&parked.run.id).await.try_into().unwrap();
        // Absent, not an empty string: a card must not draw a note nobody wrote.
        assert_eq!(to_value(&answered).get("note"), None);
    });
}
