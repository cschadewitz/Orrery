//! A run's turn limit (#2443, incubating flag `one-off-workflows`), through whole runs: every prompt of
//! a run and its child runs draws on one count, the run asks a person before the prompt that would pass
//! it, "go on" adds exactly the stated turns once, "stop" ends the whole tree, an unattended run never
//! passes it, and another process reads the same count from the store. From
//! packages/engine/test/turn-limit-2443.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{
    ErrorCode, FakeClock, Json, LocalBoxFuture, OrreryError, Promise, Result, Subscription, json, silent_logger,
};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, PromptOptions};
use orrery_core::features::only_features;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_engine::turn_limit::{
    RecordedTurnLimit, StepTurns, TURN_LIMIT_STOP, TurnLimitState, TurnTaker, counted_session,
};
use orrery_js::json::to_value;
use orrery_model::{
    AgentSelector, EffectReviewDecision, HumanInputRequest, OrreryEvent, OrreryEventInput, OrreryEventPayload,
    RunState, RunStatus, RunTurnLimit,
};
use orrery_run::human_input::{HumanAnswer, HumanInputPort, HumanInputQuery, PausingHumanInput, auto_human_input};
use orrery_run::orchestrator::{
    AnswerInput, CheckpointAttemptOptions, Orchestrator as _, OrchestratorControl as _, ReviewOptions, SessionFactory,
    SessionOrigin, StartRunOptions,
};
use orrery_run::run_context::{RunContext, RunContextDeps};
use orrery_run::step::StepSessionOptions;
use orrery_store::{
    EventFilter, EventListener, EventStore, EventSync, ExecutionInputs, ExecutionPayloadReference,
    ExecutionSensitivity, ExecutionStore, Stores, file_stores, memory_stores,
};
use orrery_testkit::{FakeSession, TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::capability_sessions::registry;
use crate::sessions::{Sessions, agents, end_turn, said, session};
use crate::support::{Custom, Engine, completed, executors, plain, starting, workflow};

const BOTH: &[&str] = &["one-off-workflows", "coordinator"];

/// Edges that lead back without end.
const ENDLESS: &str = "
id: w
name: W
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { role: coder }, prompt: a }
  b: { type: agent, agent: { role: coder }, prompt: b }
edges: [{ from: s, to: a }, { from: a, to: b }, { from: b, to: a }]
";

/// `branches` children that each prompt without end.
fn fan_out(branches: usize) -> String {
    let branch = |i: usize| {
        format!(
            "
      b{i}:
        graph:
          start: s
          nodes: {{ s: {{ type: start }}, a: {{ type: agent, agent: {{ role: coder }}, prompt: b{i} }} }}
          edges: [{{ from: s, to: a }}, {{ from: a, to: a }}]"
        )
    };
    let listed: String = (0..branches).map(branch).collect();
    format!(
        "
id: w
name: W
start: s
nodes:
  s: {{ type: start }}
  p:
    type: parallel
    concurrency: {branches}
    branches:{listed}
  e: {{ type: end }}
edges: [{{ from: s, to: p }}, {{ from: p, to: e }}]
"
    )
}

/// The first line of each prompt that was sent.
type Prompts = Rc<RefCell<Vec<String>>>;

/// Runs inside each prompt.
type During = Rc<dyn Fn(Vec<String>) -> LocalBoxFuture<'static, Result<()>>>;

struct Lab {
    orchestrator: Rc<Orchestrator>,
    prompts: Prompts,
}

impl Lab {
    fn new(source: &str) -> Self {
        Self::with(source, |_| {})
    }

    fn with(source: &str, change: impl FnOnce(&mut OrchestratorOptions)) -> Self {
        Self::prompting(source, Rc::default(), None, change)
    }

    fn during(source: &str, during: During) -> Self {
        Self::prompting(source, Rc::default(), Some(during), |_| {})
    }

    /// Another process on the store in this folder. All of them add to the same prompts.
    fn on_disk(source: &str, dir: &TempWorkspace, prompts: &Prompts) -> Self {
        Self::prompting(source, prompts.clone(), None, |options| options.stores = on_disk(dir))
    }

    fn prompting(
        source: &str,
        prompts: Prompts,
        during: Option<During>,
        change: impl FnOnce(&mut OrchestratorOptions),
    ) -> Self {
        let sent = prompts.clone();
        let sessions = Sessions::new(move |options, n| {
            let (sent, during) = (sent.clone(), during.clone());
            let mut session = session(options, n);
            session.code_review = true;
            session.on_prompt = Some(Box::new(move |input, options| {
                let text = said(&input);
                let line = text.split('\n').next().unwrap_or_default().to_owned();
                let review = options.review.is_some();
                sent.borrow_mut()
                    .push(if review { "a review".to_owned() } else { line });
                let (sent, during) = (sent.borrow().clone(), during.clone());
                Box::pin(async move {
                    if let Some(during) = during {
                        during(sent).await?;
                    }
                    let mut ended = end_turn()?;
                    ended.final_answer = review.then(|| "No findings.".to_owned());
                    Ok(ended)
                })
            }));
            Ok(session)
        });
        let engine = Engine::with([workflow(source)], |options| {
            options.agents = agents(json!([{ "id": "fake", "command": "unused", "roles": ["coder"] }]));
            options.session_factory = sessions;
            options.human_input = Some(Rc::new(PausingHumanInput));
            change(options);
        });
        Lab {
            orchestrator: engine.orchestrator,
            prompts,
        }
    }

    async fn start_and_run(&self, max: i64) -> RunState {
        let run_id = self.orchestrator.start_run(limited(max), None).await.unwrap();
        self.drive(&run_id).await
    }

    async fn drive(&self, run_id: &str) -> RunState {
        self.orchestrator.run(run_id).await.unwrap()
    }

    async fn resume(&self, run_id: &str) -> RunState {
        self.orchestrator.resume(run_id).await.unwrap()
    }

    async fn state(&self, run_id: &str) -> RunState {
        self.orchestrator.get_state(run_id).await.unwrap()
    }

    async fn used(&self, run_id: &str) -> TurnLimitState {
        let state = self.orchestrator.turn_limit_state(run_id).await.unwrap();
        state.expect("a run with a limit")
    }

    async fn pending(&self) -> Vec<HumanInputRequest> {
        self.orchestrator.pending_inputs(None, None).await.unwrap()
    }

    async fn answer(&self, asked: &HumanInputRequest, answer: &str) {
        let input = AnswerInput {
            request_id: asked.id.clone(),
            answer: answer.to_owned(),
            ..AnswerInput::default()
        };
        self.orchestrator.answer(input).await.unwrap();
    }

    fn prompts(&self) -> Vec<String> {
        self.prompts.borrow().clone()
    }
}

fn limited(max: i64) -> StartRunOptions {
    StartRunOptions {
        turn_limit: Some(RunTurnLimit { max }),
        ..starting("w", json!({}))
    }
}

fn on_disk(dir: &TempWorkspace) -> Stores {
    file_stores(dir.path().to_str().unwrap(), None, None).unwrap()
}

fn children_of(state: &RunState) -> Vec<String> {
    let steps = state.steps.values();
    steps.flat_map(|step| step.child_run_ids.clone()).collect()
}

fn counted(max: i64, allowed: i64, used: i64) -> TurnLimitState {
    TurnLimitState {
        max,
        allowed,
        used,
        stopped: false,
    }
}

#[test]
fn pauses_a_graph_that_loops_without_end_and_going_on_allows_exactly_the_stated_number_more() {
    local(async {
        let _on = only_features(BOTH);
        let lab = Lab::new(ENDLESS);
        let run = lab.start_and_run(3).await.run;
        assert_eq!(run.status, RunStatus::Paused);
        assert_eq!(lab.prompts(), ["a", "b", "a"]);
        assert_eq!(lab.used(&run.id).await, counted(3, 3, 3));
        assert_eq!(run.turn_limit, Some(RunTurnLimit { max: 3 }));
        let [asked] = lab.pending().await.try_into().unwrap();
        assert_includes(
            &to_value(&asked),
            json!({
                "kind": "decision",
                "question": "This run has used all 3 of the agent turns it may take. Let it go on for up to 3 more, or \
                             stop it here?",
                "options": [
                    { "id": "continue", "label": "Go on for up to 3 more turns" },
                    { "id": "stop", "destructive": true },
                ],
                "context": { "turnLimit": { "used": 3, "allowed": 3, "more": 3 } },
            }),
        );

        lab.answer(&asked, "continue").await;
        assert_eq!(lab.resume(&run.id).await.run.status, RunStatus::Paused);
        assert_eq!(lab.prompts(), ["a", "b", "a", "b", "a", "b"]);
        assert_eq!(lab.used(&run.id).await, counted(3, 6, 6));

        // Resuming without an answer only asks again.
        assert_eq!(lab.resume(&run.id).await.run.status, RunStatus::Paused);
        assert_eq!(lab.prompts().len(), 6);

        let again = lab.pending().await.remove(0);
        lab.answer(&again, "stop").await;
        assert_eq!(lab.resume(&run.id).await.run.status, RunStatus::Cancelled);
        assert_eq!(lab.prompts().len(), 6);
        assert_eq!(lab.pending().await, []);
    });
}

#[test]
fn holds_concurrent_branches_to_one_count_and_one_answer_lets_them_all_go_on() {
    local(async {
        let _on = only_features(BOTH);
        // Every branch is inside its first prompt at once, so they race for the turns that are left.
        let (all, open) = Promise::with_resolver();
        let lab = Lab::during(
            &fan_out(4),
            Rc::new(move |sent| {
                if sent.len() == 4 {
                    open.resolve(());
                }
                let all = all.clone();
                Box::pin(async move {
                    all.await;
                    Ok(())
                })
            }),
        );
        let run = lab.start_and_run(6).await.run;
        assert_eq!(run.status, RunStatus::Paused);
        assert_eq!(lab.prompts().len(), 6);
        let asked = lab.pending().await;
        assert_eq!(asked.len(), 4);
        // The root's record shows the limit; the runs below it draw on it without repeating it.
        assert_eq!(run.turn_limit, Some(RunTurnLimit { max: 6 }));
        for child in &asked {
            assert_eq!(lab.state(&child.run_id).await.run.turn_limit, None);
        }
        let runs: HashSet<&String> = asked.iter().map(|asked| &asked.run_id).collect();
        assert_eq!(runs.len(), 4);

        lab.answer(&asked[0], "continue").await;
        assert_eq!(lab.resume(&asked[0].run_id).await.run.id, run.id);
        assert_eq!(lab.prompts().len(), 12);
        // Every branch asks at the new limit; saying "go on" on two of them adds the turns once.
        let next = lab.pending().await;
        assert_eq!(next.len(), 4);
        lab.answer(&next[0], "continue").await;
        lab.answer(&next[1], "continue").await;
        lab.resume(&run.id).await;
        assert_eq!(lab.prompts().len(), 18);
        assert_eq!(lab.used(&run.id).await, counted(6, 18, 18));
    });
}

#[test]
fn ends_the_whole_tree_when_one_branchs_question_is_answered_with_stop_whatever_the_others_say() {
    local(async {
        let _on = only_features(BOTH);
        let lab = Lab::new(&fan_out(3));
        let run = lab.start_and_run(5).await.run;
        let asked = lab.pending().await;
        assert_eq!(asked.len(), 3);
        lab.answer(&asked[0], "stop").await;
        let ended = lab.resume(&asked[0].run_id).await;
        assert_eq!((&ended.run.id, ended.run.status), (&run.id, RunStatus::Cancelled));
        let children: HashSet<String> = children_of(&ended).into_iter().collect();
        assert_eq!(children.len(), 3);
        for child in children {
            assert_eq!(lab.state(&child).await.run.status, RunStatus::Cancelled);
        }
        assert_eq!(lab.prompts().len(), 5);
    });
}

#[test]
fn does_not_carry_on_past_a_stop_in_a_loop_that_tolerates_failed_iterations() {
    local(async {
        let _on = only_features(BOTH);
        let lab = Lab::new(
            r#"
id: w
name: W
start: s
nodes:
  s: { type: start }
  l:
    type: loop
    mode: forEach
    items: "[1, 2, 3, 4, 5]"
    maxIterations: 5
    breakOnFailure: false
    body:
      graph:
        start: s
        nodes: { s: { type: start }, a: { type: agent, agent: { role: coder }, prompt: x }, e: { type: end } }
        edges: [{ from: s, to: a }, { from: a, to: e }]
  e: { type: end }
edges: [{ from: s, to: l }, { from: l, to: e }]
"#,
        );
        let run = lab.start_and_run(2).await.run;
        assert_eq!(run.status, RunStatus::Paused);
        let asked = lab.pending().await.remove(0);
        lab.answer(&asked, "stop").await;
        let ended = lab.resume(&run.id).await;
        assert_eq!(ended.run.status, RunStatus::Cancelled);
        // Two iterations ran and the third asked; the stop starts no fourth.
        let children: HashSet<String> = children_of(&ended).into_iter().collect();
        assert_eq!(children.len(), 3);
        assert_eq!(lab.prompts().len(), 2);
    });
}

#[test]
fn reads_the_same_count_and_an_answer_given_before_a_restart_in_another_process() {
    local(async {
        let _on = only_features(BOTH);
        let (dir, prompts, source) = (TempWorkspace::new(), Prompts::default(), fan_out(2));
        let first = Lab::on_disk(&source, &dir, &prompts);
        let run = first.start_and_run(4).await.run;
        assert_eq!(first.used(&run.id).await, counted(4, 4, 4));

        let second = Lab::on_disk(&source, &dir, &prompts);
        assert_eq!(second.used(&run.id).await, counted(4, 4, 4));
        second.resume(&run.id).await;
        assert_eq!(prompts.borrow().len(), 4);
        let asked = second.pending().await.remove(0);
        second.answer(&asked, "continue").await;

        let third = Lab::on_disk(&source, &dir, &prompts);
        third.resume(&run.id).await;
        assert_eq!(prompts.borrow().len(), 8);
        assert_eq!(third.used(&run.id).await, counted(4, 8, 8));
    });
}

#[test]
fn holds_two_processes_driving_runs_of_one_tree_to_the_same_count() {
    local(async {
        let _on = only_features(BOTH);
        let (dir, prompts, source) = (TempWorkspace::new(), Prompts::default(), fan_out(2));
        let first = Lab::on_disk(&source, &dir, &prompts);
        let run = first.start_and_run(5).await.run;
        let asked = first.pending().await.remove(0);
        first.answer(&asked, "continue").await;
        let [left, right] = children_of(&first.state(&run.id).await).try_into().unwrap();
        let second = Lab::on_disk(&source, &dir, &prompts);
        // Each child is driven by its own process; the answered one's grant reaches both, or the other
        // asks again, and together they never pass it.
        first.drive(&asked.run_id).await;
        tokio::join!(first.drive(&left), second.drive(&right));
        assert_eq!(prompts.borrow().len(), 10);
        assert_eq!(second.used(&run.id).await, counted(5, 10, 10));
    });
}

/// Holds the writer of the first `agent.turn.started` once it is written.
struct HeldTurn {
    inner: Rc<dyn EventStore>,
    reached: RefCell<Option<Box<dyn FnOnce()>>>,
    released: Promise<()>,
}

#[async_trait(?Send)]
impl EventStore for HeldTurn {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let written = self.inner.append(input).await?;
        if matches!(written.payload, OrreryEventPayload::AgentTurnStarted(_)) {
            if let Some(reached) = self.reached.take() {
                reached();
            }
            self.released.clone().await;
        }
        Ok(written)
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.inner.read(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

/// Answers every question with "stop".
struct Stops;

impl HumanInputPort for Stops {
    fn ask(&self, _: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        Ok(Promise::resolved(Ok(Some(TURN_LIMIT_STOP.to_owned()))))
    }
}

#[test]
fn sends_nothing_from_a_branch_in_another_process_that_took_its_turn_before_the_stop_was_recorded() {
    local(async {
        let _on = only_features(BOTH);
        let (dir, prompts, source) = (TempWorkspace::new(), Prompts::default(), fan_out(2));
        let first = Lab::on_disk(&source, &dir, &prompts);
        let run = first.start_and_run(2).await.run;
        assert_eq!(prompts.borrow().len(), 2);
        let asked = first.pending().await.remove(0);
        first.answer(&asked, "continue").await;
        let mut children = children_of(&first.state(&run.id).await).into_iter();
        let other = children.find(|child| *child != asked.run_id).unwrap();

        // The answered branch goes on, and is held between taking its turn and handing its prompt over.
        let (held, reach) = Promise::with_resolver();
        let (released, release) = Promise::with_resolver();
        let slow = Lab::prompting(&source, prompts.clone(), None, |options| {
            options.stores = on_disk(&dir);
            options.stores.events = Rc::new(HeldTurn {
                inner: options.stores.events.clone(),
                reached: RefCell::new(Some(Box::new(move || reach.resolve(())))),
                released,
            });
        });
        let answered = asked.run_id.clone();
        let slow_run = Promise::spawn(async move { slow.drive(&answered).await.run.status });
        held.await;

        // Meanwhile its sibling, in this process, uses the last turn and is stopped at the limit.
        let stopping = Lab::prompting(&source, prompts.clone(), None, |options| {
            options.stores = on_disk(&dir);
            options.human_input = Some(Rc::new(Stops));
        });
        assert_eq!(stopping.drive(&other).await.run.status, RunStatus::Cancelled);
        assert_eq!(prompts.borrow().len(), 3);
        let stopped = TurnLimitState {
            stopped: true,
            ..counted(2, 4, 4)
        };
        assert_eq!(stopping.used(&run.id).await, stopped);

        release.resolve(());
        assert_eq!(slow_run.await, RunStatus::Cancelled);
        assert_eq!(prompts.borrow().len(), 3);
    });
}

/// Not in the TypeScript file. Another process's stop reaches a run between two steps, too, whatever they are.
#[test]
fn takes_no_further_step_of_any_kind_once_the_stop_is_recorded() {
    local(async {
        let _on = only_features(BOTH);
        let source = "
id: w
name: W
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { role: coder }, prompt: a }
  x: { type: set, vars: { gone: on } }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: x }, { from: x, to: e }]
";
        let (stores, tree) = (memory_stores(None), Rc::new(RefCell::new(String::new())));
        let (execution, stopped) = (stores.execution.clone(), tree.clone());
        let stop: During = Rc::new(move |_| {
            let (execution, key) = (execution.clone(), format!("run-turn-stop:{}", stopped.borrow()));
            Box::pin(async move { execution.put_generation(&key, json!({})).await.map(drop) })
        });
        let lab = Lab::prompting(source, Rc::default(), Some(stop), |options| options.stores = stores);
        let run_id = lab.orchestrator.start_run(limited(5), None).await.unwrap();
        tree.replace(run_id.clone());
        let state = lab.drive(&run_id).await;
        assert_eq!(state.run.status, RunStatus::Cancelled);
        assert_eq!(lab.prompts(), ["a"]);
        let nodes: Vec<&str> = state.steps.values().map(|step| step.node_id.as_str()).collect();
        assert_eq!(nodes, ["s", "a"]);
    });
}

/// Gives the first session out only when a second one is asked for.
struct OpensBoth {
    inner: Rc<dyn SessionFactory>,
    first: Cell<bool>,
    both: Promise<()>,
    open: RefCell<Option<Box<dyn FnOnce()>>>,
}

#[async_trait(?Send)]
impl SessionFactory for OpensBoth {
    async fn open(&self, options: OpenSessionOptions, origin: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        if !self.first.replace(false)
            && let Some(open) = self.open.take()
        {
            open();
        }
        self.both.clone().await;
        self.inner.open(options, origin).await
    }
}

/// Not in the TypeScript file: a code review (#1176) has a place of its own that asks and counts.
#[test]
fn counts_a_code_review_and_asks_before_it_opens_a_session_or_says_that_it_began() {
    let begun = async |lab: &Lab, run_id: &str| {
        let events = lab.orchestrator.stores().events.read(run_id).await.unwrap();
        let is_start = |event: &&OrreryEvent| matches!(event.payload, OrreryEventPayload::AgentTurnStarted(_));
        events.iter().filter(is_start).count()
    };
    local(async {
        let _on = only_features(BOTH);
        let lab = Lab::new(
            "
id: w
name: W
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { role: coder }, prompt: a }
  r: { type: agent, agent: { role: coder }, review: { target: uncommitted-changes } }
  b: { type: agent, agent: { role: coder }, prompt: b }
edges: [{ from: s, to: a }, { from: a, to: r }, { from: r, to: b }]
",
        );
        let run = lab.start_and_run(1).await.run;
        let asked = lab.pending().await.remove(0);
        // As a step asks that has sent nothing yet; one that has says that it starts over.
        let question = "This run has used all 1 of the agent turns it may take. Let it go on for up to 1 more, or stop it \
                        here?";
        assert_eq!((run.status, asked.question.as_str()), (RunStatus::Paused, question));
        lab.answer(&asked, "continue").await;
        assert_eq!(lab.resume(&run.id).await.run.status, RunStatus::Paused);
        assert_eq!(lab.prompts(), ["a", "a review"]);
        assert_eq!(lab.used(&run.id).await, counted(1, 2, 2));

        // Two at once that saw a turn left: only the one that got it says that its turn began.
        let source = fan_out(2);
        let source = source.replace("prompt: b0", "review: { target: uncommitted-changes }");
        let source = source.replace("prompt: b1", "review: { target: uncommitted-changes }");
        let lab = Lab::with(&source, |options| {
            let (both, open) = Promise::with_resolver();
            options.session_factory = Rc::new(OpensBoth {
                inner: options.session_factory.clone(),
                first: Cell::new(true),
                both,
                open: RefCell::new(Some(Box::new(move || open.resolve(())))),
            });
        });
        let state = lab.start_and_run(1).await;
        assert_eq!(lab.prompts(), ["a review"]);
        let mut said = 0;
        for child in children_of(&state) {
            said += begun(&lab, &child).await;
        }
        assert_eq!(said, 1);
    });
}

/// A live view of a run in this engine.
async fn context_of(engine: &Engine, run_id: &str) -> Rc<RunContext> {
    let orchestrator = engine.orchestrator.clone();
    let deps = RunContextDeps {
        stores: orchestrator.stores().clone(),
        clock: Rc::new(FakeClock::new()),
        logger: silent_logger(),
        work_items: Rc::new(orchestrator.plan.clone()),
        load_state: Rc::new(move |id| {
            let orchestrator = orchestrator.clone();
            Box::pin(async move { orchestrator.get_state(&id).await })
        }),
    };
    RunContext::load(run_id, plain("w", "1").into(), deps).await.unwrap()
}

/// `promptSent: false`: the caller knows that nothing left.
#[track_caller]
fn assert_unsent<T>(result: Result<T>) {
    let Err(error) = result else { panic!("it was sent") };
    assert_eq!(*error.code(), ErrorCode::Cancelled);
    assert_eq!(error.details().map(to_value), Some(json!({ "promptSent": false })));
}

#[test]
fn lets_a_recorded_stop_win_over_turns_that_are_left_taken_or_not() {
    local(async {
        let engine = Engine::new([plain("w", "1")]);
        let run_id = engine.open("w").await;
        let run = context_of(&engine, &run_id).await;
        let store = engine.orchestrator.stores().execution.clone();
        let limit = RecordedTurnLimit {
            max: 5,
            count_run_id: run_id.clone(),
            tree_run_id: run_id.clone(),
        };
        let (sent, stopped) = (Prompts::default(), Rc::new(RefCell::new(Vec::new())));
        let branch = || {
            let taker = TurnTaker {
                run: run.clone(),
                step_run_id: "step_a".to_owned(),
                node_id: "a".to_owned(),
                attempt: 1,
                clock: Rc::new(FakeClock::new()),
                human_input: Rc::new(PausingHumanInput),
            };
            let stopped = stopped.clone();
            let stop = move |reason: String| -> LocalBoxFuture<'static, ()> {
                stopped.borrow_mut().push(reason);
                Box::pin(async {})
            };
            let turns = Rc::new(StepTurns::new(store.clone(), limit.clone(), taker, Box::new(stop)));
            let mut session = FakeSession::new("sess", "fake");
            let sent = sent.clone();
            session.on_prompt = Some(Box::new(move |input, _| {
                sent.borrow_mut().push(said(&input));
                Box::pin(async { end_turn() })
            }));
            (turns.clone(), counted_session(Rc::new(session), turns))
        };
        let (turns, ready) = branch();
        turns.take().await.unwrap();
        ready.prompt("before".into(), PromptOptions::default()).await.unwrap();
        turns.take().await.unwrap();
        store
            .put_generation(&format!("run-turn-stop:{run_id}"), json!({}))
            .await
            .unwrap();

        // The turn was taken before the stop; its prompt says it never left.
        assert_unsent(ready.prompt("after".into(), PromptOptions::default()).await);
        // No turn was taken yet: none is now, with three left.
        let (turns, late) = branch();
        assert!(!turns.has_room().await.unwrap());
        assert_unsent(turns.take().await);
        assert_unsent(late.prompt("late".into(), PromptOptions::default()).await);
        let third = store.get_generation(&format!("run-turn:{run_id}:3")).await.unwrap();
        assert_eq!(third, None);
        assert_eq!(*sent.borrow(), ["before"]);
        assert_eq!(*stopped.borrow(), ["stopped at its limit of 5 agent turns"; 3]);
    });
}

/// The capability here is an MCP server of the catalog; a skill is asked for in the same place, and can be
/// read on Linux only.
#[test]
fn reads_the_stop_again_after_the_capability_check_that_comes_before_a_prompt() {
    local(async {
        let _on = only_features(BOTH);
        let (run_id, opened) = (Rc::new(RefCell::new(String::new())), Rc::new(Cell::new(false)));
        let (stopped, is_open) = (run_id.clone(), opened.clone());
        let prompts = Prompts::default();
        let sent = prompts.clone();
        let sessions = Sessions::new(move |options, n| {
            opened.set(true);
            let mut session = session(options, n);
            let sent = sent.clone();
            session.on_prompt = Some(Box::new(move |input, _| {
                sent.borrow_mut().push(said(&input));
                Box::pin(async { end_turn() })
            }));
            Ok(session)
        });
        let source = "
id: w
name: W
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { role: coder }, prompt: a, capabilities: { mcpServers: { enable: [db] } } }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
";
        let checks_open = is_open.clone();
        // Any program that is there will do, for nothing starts it.
        let program = std::env::current_exe().unwrap();
        let engine = Engine::with([workflow(source)], |options| {
            options.agents = registry(&json!({
                "capabilities": { "mcpServers": { "db": { "command": program } } },
                "agents": [{
                    "id": "fake", "command": "unused", "roles": ["coder"],
                    "capabilities": { "mcpServers": { "available": ["db"] } },
                }],
            }));
            options.session_factory = sessions;
            let store = options.stores.execution.clone();
            // Once the session is open, the only check left is the one before the prompt.
            options.capability_use = Some(Rc::new(move |_, _| {
                let (store, is_open) = (store.clone(), checks_open.get());
                let key = format!("run-turn-stop:{}", stopped.borrow());
                Box::pin(async move {
                    if is_open {
                        store.put_generation(&key, json!({})).await?;
                    }
                    Ok(())
                })
            }));
        });
        let started = engine.orchestrator.start_run(limited(3), None).await.unwrap();
        run_id.replace(started.clone());
        let ended = engine.orchestrator.run(&started).await.unwrap();
        assert_eq!(ended.run.status, RunStatus::Cancelled, "{:?}", ended.run.error);
        assert!(is_open.get());
        let used = engine.orchestrator.turn_limit_state(&started).await.unwrap().unwrap();
        assert_eq!((used.used, used.stopped), (1, true));
        assert_eq!(*prompts.borrow(), Vec::<String>::new());
    });
}

#[test]
fn stops_an_unattended_run_at_the_limit_even_when_it_is_told_to_answer_continue() {
    for answer in [None, Some("continue".to_owned())] {
        local(async {
            let _on = only_features(BOTH);
            let lab = Lab::with(&fan_out(2), |options| {
                options.human_input = Some(auto_human_input(answer));
            });
            let run = lab.start_and_run(3).await.run;
            assert_eq!(run.status, RunStatus::Cancelled);
            assert!(lab.prompts().len() <= 3);
            let used = lab.used(&run.id).await;
            assert_eq!((used.allowed, used.stopped), (3, true));
        });
    }
}

#[test]
fn counts_follow_ups_and_retries_and_starts_the_step_over_when_it_is_stopped_between_them() {
    local(async {
        let _on = only_features(BOTH);
        let lab = Lab::new(
            r#"
id: w
name: W
start: s
nodes:
  s: { type: start }
  a:
    type: agent
    agent: { role: coder }
    prompt: a
    produces: [{ kind: spec, path: "never-written.md" }]
    completion: { maxFollowUps: 2, maxAttempts: 1 }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
"#,
        );
        let run = lab.start_and_run(2).await.run;
        assert_eq!(run.status, RunStatus::Paused);
        assert_eq!(lab.prompts().len(), 2);
        let asked = lab.pending().await.remove(0);
        let starts_over = "The step that needs the next turn starts over if it goes on.";
        assert!(asked.question.contains(starts_over), "{}", asked.question);
        lab.answer(&asked, "continue").await;
        lab.resume(&run.id).await;
        let prompts = lab.prompts();
        assert_eq!((prompts.len(), prompts[2].as_str()), (4, "a"));
    });
}

#[test]
fn counts_a_prompt_an_executor_of_another_node_type_sends() {
    local(async {
        let _on = only_features(BOTH);
        let asks = Custom::new("custom:ask", |ctx| async move {
            let coder: AgentSelector = orrery_js::json::from_value(json!({ "role": "coder" })).unwrap();
            let opened = ctx.open_session(&coder, StepSessionOptions::default()).await?;
            let sent = opened.session.prompt("custom".into(), PromptOptions::default()).await;
            (opened.release)().await?;
            sent.map(|_| completed())
        });
        let source = r#"
id: w
name: W
start: s
nodes: { s: { type: start }, a: { type: "custom:ask" } }
edges: [{ from: s, to: a }, { from: a, to: a }]
"#;
        let lab = Lab::with(source, |options| options.executors = Some(executors([asks])));
        let run = lab.start_and_run(2).await.run;
        assert_eq!(run.status, RunStatus::Paused);
        assert_eq!(lab.prompts(), ["custom", "custom"]);
    });
}

#[test]
fn goes_on_with_the_sources_count_in_a_checkpoint_attempt_and_stopping_one_leaves_the_next_able_to_ask() {
    local(async {
        let _on = only_features(BOTH);
        let fails = Rc::new(Cell::new(true));
        let failing = fails.clone();
        let lab = Lab::during(
            "
id: w
name: W
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { role: coder }, prompt: a }
  b: { type: agent, agent: { role: coder }, prompt: b, completion: { maxAttempts: 1 } }
edges: [{ from: s, to: a }, { from: a, to: b }, { from: b, to: b }]
",
            Rc::new(move |sent| {
                let crashes = failing.get() && sent.last().is_some_and(|last| last == "b");
                Box::pin(async move {
                    if crashes {
                        return Err(OrreryError::plain("agent crashed"));
                    }
                    Ok(())
                })
            }),
        );
        let source = lab.start_and_run(3).await;
        assert_eq!(source.run.status, RunStatus::Failed);
        fails.set(false);
        let source_id = &source.run.id;
        let failed = source.step_order.last().unwrap();
        let reviewed = lab.orchestrator.review_effect(
            source_id,
            failed,
            EffectReviewDecision::RunAgain,
            ReviewOptions::default(),
        );
        reviewed.await.unwrap();
        let attempt = async || {
            let options = CheckpointAttemptOptions {
                run_id: source_id.clone(),
                ..CheckpointAttemptOptions::default()
            };
            let attempt = lab.orchestrator.start_checkpoint_attempt(options).await.unwrap();
            lab.drive(&attempt).await.run
        };
        let first = attempt().await;
        assert_eq!(first.status, RunStatus::Paused);
        assert_eq!(first.turn_limit, Some(RunTurnLimit { max: 3 }));
        assert_eq!(lab.prompts(), ["a", "b", "b"]);
        let asked = lab.pending().await.remove(0);
        lab.answer(&asked, "stop").await;
        assert_eq!(lab.resume(&first.id).await.run.status, RunStatus::Cancelled);

        assert_eq!(attempt().await.status, RunStatus::Paused);
        assert_eq!(lab.prompts().len(), 3);
    });
}

/// Counts the write-once records.
struct CountedRecords {
    inner: Rc<dyn ExecutionStore>,
    written: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl ExecutionStore for CountedRecords {
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        self.inner.get_generation(id).await
    }
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        self.written.set(self.written.get() + 1);
        self.inner.put_generation(id, snapshot).await
    }
    async fn get_inputs(&self, run_id: &str) -> Result<Option<ExecutionInputs>> {
        self.inner.get_inputs(run_id).await
    }
    async fn put_inputs(&self, inputs: ExecutionInputs) -> Result<()> {
        self.inner.put_inputs(inputs).await
    }
    async fn add_sensitivity(&self, run_id: &str, sensitivity: ExecutionSensitivity) -> Result<()> {
        self.inner.add_sensitivity(run_id, sensitivity).await
    }
    async fn get_payload(&self, run_id: &str, r#ref: &str, r#type: &str) -> Result<Json> {
        self.inner.get_payload(run_id, r#ref, r#type).await
    }
    async fn get_payloads(&self, references: Vec<ExecutionPayloadReference>) -> Result<Vec<Json>> {
        self.inner.get_payloads(references).await
    }
    async fn put_payload(&self, r#ref: &str, input: OrreryEventInput) -> Result<()> {
        self.inner.put_payload(r#ref, input).await
    }
}

#[test]
fn changes_nothing_for_a_run_without_a_limit_with_the_flag_on_or_off() {
    let source = "
id: w
name: W
start: s
nodes: { s: { type: start }, a: { type: agent, agent: { role: coder }, prompt: a }, e: { type: end } }
edges: [{ from: s, to: a }, { from: a, to: e }]
";
    for flags in [BOTH, &["coordinator"]] {
        local(async {
            let _on = only_features(flags);
            let written = Rc::<Cell<usize>>::default();
            let lab = Lab::with(source, |options| {
                options.stores = memory_stores(None);
                options.stores.execution = Rc::new(CountedRecords {
                    inner: options.stores.execution.clone(),
                    written: written.clone(),
                });
            });
            let run_id = lab
                .orchestrator
                .start_run(starting("w", json!({})), None)
                .await
                .unwrap();
            let run = lab.drive(&run_id).await.run;
            assert_eq!((run.status, run.turn_limit), (RunStatus::Completed, None));
            assert_eq!(lab.prompts(), ["a"]);
            assert_eq!(written.get(), 0);
            assert_eq!(lab.orchestrator.turn_limit_state(&run_id).await.unwrap(), None);
        });
    }
}

#[test]
fn refuses_a_limit_without_its_flags_out_of_range_or_on_a_child_run_before_anything_is_written() {
    local(async {
        let lab = Lab::new(ENDLESS);
        let refusal = async |options: StartRunOptions| {
            let refused = lab.orchestrator.start_run(options, None).await.unwrap_err();
            refused.code().clone()
        };
        let on = only_features(BOTH);
        for max in [0, -1, 1_001] {
            assert_eq!(refusal(limited(max)).await, ErrorCode::RunState);
        }
        let child = StartRunOptions {
            parent_run_id: Some("run_x".to_owned()),
            ..limited(3)
        };
        assert_eq!(refusal(child).await, ErrorCode::RunState);
        drop(on);
        for flag in BOTH {
            let _one = only_features(&[flag]);
            assert_eq!(refusal(limited(3)).await, ErrorCode::NotSupported);
        }
        assert_eq!(lab.orchestrator.list_runs().await.unwrap(), Vec::<String>::new());
    });
}
