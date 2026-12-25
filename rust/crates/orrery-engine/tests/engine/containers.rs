//! Loops, parallel branches, sub-workflows, set and decision nodes, cancellation and resume, with no
//! agents involved. From packages/engine/test/containers.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, ErrorCode, Json, Promise, Result, json};
use orrery_engine::orchestrator::OrchestratorOptions;
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::{
    ChildRunLink, EffectReviewDecision, NodeDef, OrreryEventPayload, OrreryEventType, RunStarted, RunState, RunStatus,
    StepCompleted, StepResult, StepRun, StepStatus, StepWaiting, VarsSet,
};
use orrery_run::human_input::{HumanAnswer, HumanInputPort, HumanInputQuery, PausingHumanInput};
use orrery_run::live_input::{LiveExecution, LiveHumanInput};
use orrery_run::orchestrator::{AnswerInput, Orchestrator as _, OrchestratorControl as _, ReviewOptions};
use orrery_run::step::StepContext;
use orrery_store::Stores;
use orrery_testkit::{assert_includes, local, until};
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use crate::support::{Custom, Engine, completed, executors, workflow};

const GATED: &str = r#"
id: gated
name: gated
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?" }
  ok: { type: end, outcome: success }
  no: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: ok, when: "choice == 'approve'" }
  - { from: gate, to: no }
"#;

/// The string that a made-up node carries under `name`.
fn field(ctx: &Rc<dyn StepContext>, name: &str) -> Json {
    match &**ctx.node() {
        NodeDef::Custom(node) => node.extra[name].clone(),
        node => panic!("{} is not made up", node.r#type()),
    }
}

/// An orchestrator with two node types of the test's own, and how often each ran.
struct Lab {
    engine: Engine,
    records: Rc<Cell<usize>>,
    hangs: Rc<Cell<usize>>,
    hung: Promise<()>,
}

impl Lab {
    fn new(sources: &[&str]) -> Self {
        Self::with(sources, |_| {})
    }

    /// Over the stores of an earlier one, as when a process died and was replaced: the old
    /// orchestrator's runs simply never end, the new one resumes from the log.
    fn over(stores: &Stores, sources: &[&str]) -> Self {
        Self::with(sources, |options| options.stores = stores.clone())
    }

    fn with(sources: &[&str], change: impl FnOnce(&mut OrchestratorOptions)) -> Self {
        let (records, hangs) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let (hung, hanging) = Promise::with_resolver();
        let count = records.clone();
        let record = Custom::new("custom:record", move |ctx| {
            count.set(count.get() + 1);
            async move {
                let mut log = match ctx.run().state.borrow().run.vars.get("log") {
                    Some(Json::Array(log)) => log.clone(),
                    _ => Vec::new(),
                };
                log.push(field(&ctx, "value"));
                let vars = [("log".to_owned(), Json::Array(log))].into_iter().collect();
                ctx.emit(VarsSet { vars }.into()).await?;
                Ok(completed())
            }
        });
        let count = hangs.clone();
        // Never returns on its first attempt when `when` is truthy - a step the process "died" in.
        let hang = Custom::new("custom:hang", move |ctx| {
            count.set(count.get() + 1);
            let hanging = hanging.clone();
            async move {
                let when = field(&ctx, "when");
                if ctx.step().attempt == 1 && ctx.evaluate(when.as_str().unwrap(), None).await?.truthy() {
                    hanging.resolve(());
                    std::future::pending::<()>().await;
                }
                Ok(completed())
            }
        });
        let engine = Engine::with(sources.iter().map(|source| workflow(source)), |options| {
            options.executors = Some(executors([record, hang]));
            change(options);
        });
        Lab {
            engine,
            records,
            hangs,
            hung,
        }
    }

    fn stores(&self) -> &Stores {
        self.engine.orchestrator.stores()
    }

    async fn run(&self, workflow_id: &str) -> RunState {
        self.engine.start_and_run(workflow_id, json!({})).await
    }

    fn driving(&self, run_id: &str) -> Promise<Result<RunState>> {
        let (orchestrator, run_id) = (self.engine.orchestrator.clone(), run_id.to_owned());
        Promise::spawn(async move { orchestrator.run(&run_id).await })
    }

    async fn state(&self, run_id: &str) -> RunState {
        self.engine.orchestrator.get_state(run_id).await.unwrap()
    }

    async fn cancel(&self, run_id: &str, reason: Option<&str>) {
        let reason = reason.map(str::to_owned);
        self.engine
            .orchestrator
            .cancel(run_id, reason, None, None)
            .await
            .unwrap();
    }

    async fn run_again(&self, run_id: &str, step_run_id: &str) {
        let options = ReviewOptions::default();
        self.engine
            .orchestrator
            .review_effect(run_id, step_run_id, EffectReviewDecision::RunAgain, options)
            .await
            .unwrap();
    }

    /// The child died inside a step that may have acted, so driving the parent is refused, naming that
    /// step, before anything is touched (#357). An operator's review lets it run again.
    async fn review_interrupted_child(&self, run_id: &str, child_run_id: &str) {
        let before = self.engine.types(run_id).await;
        let refusal = self.engine.orchestrator.run(run_id).await.unwrap_err();
        assert_eq!(*refusal.code(), ErrorCode::EffectReviewRequired);
        let details = refusal.details().cloned().unwrap();
        assert_eq!(details["runId"], child_run_id);
        assert_eq!(self.engine.types(run_id).await, before);
        self.run_again(child_run_id, details["stepRunId"].as_str().unwrap())
            .await;
    }
}

fn step(state: &RunState, index: usize) -> &StepRun {
    &state.steps[&state.step_order[index]]
}

fn children(step: &StepRun) -> Vec<&str> {
    step.child_run_ids.iter().map(String::as_str).collect()
}

fn branches(step: &StepRun) -> Vec<&str> {
    let name = |child: &'_ ChildRunLink| child.branch.is_some();
    assert!(step.children.iter().all(name));
    step.children
        .iter()
        .filter_map(|child| child.branch.as_deref())
        .collect()
}

/// `nodeId:attempt:status` of every step.
fn summary(state: &RunState) -> Vec<String> {
    let steps = state.step_order.iter().map(|id| &state.steps[id]);
    steps
        .map(|step| format!("{}:{}:{}", step.node_id, step.attempt, step.status.as_str()))
        .collect()
}

fn ended(state: &RunState, status: RunStatus) {
    assert_eq!(state.run.status, status, "{:?}", state.run.error);
}

fn error(state: &RunState) -> &str {
    ended(state, RunStatus::Failed);
    &state.run.error.as_ref().unwrap().message
}

fn data(step: &StepRun) -> Json {
    to_value(&step.result.as_ref().unwrap().data)
}

#[test]
fn a_while_loop_runs_a_nested_graph_as_child_runs_and_exposes_iteration_vars() {
    local(async {
        let lab = Lab::new(&[r#"
id: loops
name: loops
vars: { n: 0 }
start: s
nodes:
  s: { type: start }
  loop:
    type: loop
    mode: while
    condition: "iteration < 3"
    body:
      graph:
        start: s
        nodes:
          s: { type: start }
          rec: { type: "custom:record", value: "=iteration" }
          e: { type: end }
        edges: [{ from: s, to: rec }, { from: rec, to: e }]
  e: { type: end }
edges: [{ from: s, to: loop }, { from: loop, to: e }]
"#]);
        let state = lab.run("loops").await;
        ended(&state, RunStatus::Completed);
        let looped = step(&state, 1);
        assert_eq!(looped.child_run_ids.len(), 3);
        assert_includes(&data(looped), json!({ "iterations": 3, "ok": true }));
        let child = lab.state(&looped.child_run_ids[2]).await;
        assert_eq!(child.run.workflow_id, "loops::loop");
        assert_includes(&child.run.vars, json!({ "iteration": 2, "index": 2 }));
    });
}

#[test]
fn for_each_parallel_subworkflow_decision_routing_and_set() {
    local(async {
        let lab = Lab::new(&[
            r#"
id: child
name: child
start: s
nodes:
  s: { type: start }
  d:
    type: decision
    source: { kind: expression, expr: "item.ok ? 'yes' : 'no'" }
    options: [yes, no]
  ok: { type: end, outcome: success }
  bad: { type: end, outcome: failure }
edges:
  - { from: s, to: d }
  - { from: d, to: ok, when: "choice == 'yes'" }
  - { from: d, to: bad }
"#,
            r#"
id: parent
name: parent
vars: { items: [{ ok: true }, { ok: true }] }
start: s
nodes:
  s: { type: start }
  init: { type: set, vars: { count: "=len(vars.items)" } }
  par:
    type: parallel
    forEach: { items: "vars.items", body: { workflow: child } }
    concurrency: 2
  sub: { type: subworkflow, workflow: child, vars: { item: "=first(vars.items)" } }
  e: { type: end }
edges: [{ from: s, to: init }, { from: init, to: par }, { from: par, to: sub }, { from: sub, to: e }]
"#,
        ]);
        let state = lab.run("parent").await;
        ended(&state, RunStatus::Completed);
        assert_eq!(step(&state, 2).child_run_ids.len(), 2);
        assert_includes(&data(step(&state, 3)), json!({ "ok": true }));

        // A failing branch fails the parallel node with join: all.
        let vars = json!({ "items": [{ "ok": true }, { "ok": false }] });
        let failing = lab.engine.start_and_run("parent", vars).await;
        assert!(error(&failing).contains("1 of 2 branches did not succeed"));
    });
}

/// Four branches, one at a time; the first one settles the join.
fn fan_out(first: &str, join: &str, fail_fast: bool) -> String {
    let branch = |value: &str, outcome: &str| {
        format!(
            r#"{{ graph: {{ start: s, nodes: {{ s: {{ type: start }}, r: {{ type: "custom:record", value: {value} }}, e: {{ type: end, outcome: {outcome} }} }}, edges: [{{ from: s, to: r }}, {{ from: r, to: e }}] }} }}"#
        )
    };
    let (a, b, c, d) = (
        branch("a", first),
        branch("b", "success"),
        branch("c", "success"),
        branch("d", "success"),
    );
    format!(
        "
id: fanout
name: fanout
start: s
nodes:
  s: {{ type: start }}
  par:
    type: parallel
    concurrency: 1
    join: {join}
    failFast: {fail_fast}
    branches:
      a: {a}
      b: {b}
      c: {c}
      d: {d}
  e: {{ type: end }}
edges: [{{ from: s, to: par }}, {{ from: par, to: e }}]
"
    )
}

#[test]
fn fail_fast_stops_a_parallel_node_as_soon_as_one_branch_decides_the_join() {
    local(async {
        // join: all - the first failing branch means the rest can no longer help.
        let failing = Lab::new(&[&fan_out("failure", "all", true)]);
        let stopped = failing.run("fanout").await;
        assert!(error(&stopped).contains("1 of 4 branches did not succeed (3 not started: failFast)"));
        assert_eq!(step(&stopped, 1).child_run_ids.len(), 1);
        assert_eq!(failing.records.get(), 1);

        // failFast: false keeps the old behaviour - every branch runs before the node fails.
        let all = Lab::new(&[&fan_out("failure", "all", false)]);
        let ran = all.run("fanout").await;
        assert_eq!(error(&ran), "parallel 'par': 1 of 4 branches did not succeed");
        assert_eq!(step(&ran, 1).child_run_ids.len(), 4);
        assert_eq!(all.records.get(), 4);

        // join: any - the first succeeding branch already wins, so the rest are pointless.
        let any = Lab::new(&[&fan_out("success", "any", true)]);
        let won = any.run("fanout").await;
        ended(&won, RunStatus::Completed);
        assert_eq!(step(&won, 1).child_run_ids.len(), 1);
        assert_includes(&data(step(&won, 1)), json!({ "skipped": 3 }));
        assert_eq!(any.records.get(), 1);
    });
}

#[test]
fn fail_fast_cancels_branches_that_are_still_running() {
    local(async {
        let lab = Lab::new(&[r#"
id: racy
name: racy
start: s
nodes:
  s: { type: start }
  par:
    type: parallel
    concurrency: 2
    branches:
      a: { graph: { start: s, nodes: { s: { type: start }, e: { type: end, outcome: failure } }, edges: [{ from: s, to: e }] } }
      b:
        graph:
          start: s
          nodes:
            s: { type: start }
            spin:
              type: loop
              mode: while
              condition: "true"
              maxIterations: 100000
              body:
                graph:
                  start: s
                  nodes: { s: { type: start }, r: { type: "custom:record", value: b }, e: { type: end } }
                  edges: [{ from: s, to: r }, { from: r, to: e }]
            e: { type: end }
          edges: [{ from: s, to: spin }, { from: spin, to: e }]
  e: { type: end }
edges: [{ from: s, to: par }, { from: par, to: e }]
"#]);
        let state = lab.run("racy").await;
        ended(&state, RunStatus::Failed);
        let par = step(&state, 1);
        assert_eq!(branches(par), ["a", "b"]);
        // Branch 'b' would otherwise spin for 100k iterations; the failed branch 'a' stopped it.
        let spinner = &par.child_run_ids[1];
        assert_eq!(lab.state(spinner).await.run.status, RunStatus::Cancelled);
        let reason = lab.stores().events.read(spinner).await.unwrap();
        let reason = reason.iter().find_map(|event| match &event.payload {
            OrreryEventPayload::RunCancelled(cancelled) => cancelled.reason.clone(),
            _ => None,
        });
        let reason = reason.unwrap();
        assert!(reason.contains("branch 'a' decided join 'all' (failFast)"), "{reason}");
    });
}

#[test]
fn resumes_an_interrupted_run_from_its_event_log() {
    local(async {
        let lab = Lab::new(&[r#"
id: resumable
name: resumable
start: s
nodes:
  s: { type: start }
  a: { type: "custom:record", value: a }
  b: { type: "custom:record", value: b }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: b }, { from: b, to: e }]
"#]);
        // Simulate a crash after step 'a' completed: hand-craft the log up to that point.
        let run_id = lab.engine.open("resumable").await;
        lab.engine.record(&run_id, RunStarted {}).await;
        lab.engine.step(&run_id, "step_x", "a", "custom:record").await;
        let completed = StepCompleted {
            step_run_id: "step_x".to_owned(),
            result: StepResult::default(),
        };
        lab.engine.record(&run_id, completed).await;
        let state = lab.engine.orchestrator.run(&run_id).await.unwrap();
        ended(&state, RunStatus::Completed);
        let nodes: Vec<_> = (0..state.step_order.len()).map(|n| &*step(&state, n).node_id).collect();
        assert_eq!(nodes, ["a", "b", "e"]);

        // A run interrupted mid-step is retried as a new attempt.
        let run_id = lab.engine.open("resumable").await;
        lab.engine.record(&run_id, RunStarted {}).await;
        lab.engine.step(&run_id, "step_y", "b", "custom:record").await;
        // It may have acted, so nothing attempts it again until an operator reviews it (#357).
        let refused = lab.engine.orchestrator.run(&run_id).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::EffectReviewRequired);
        assert_eq!(lab.state(&run_id).await.step_order, ["step_y"]);
        lab.run_again(&run_id, "step_y").await;
        let state = lab.engine.orchestrator.run(&run_id).await.unwrap();
        assert_eq!(state.steps["step_y"].status, StepStatus::Cancelled);
        assert_eq!(summary(&state), ["b:1:cancelled", "b:2:completed", "e:1:completed"]);
    });
}

#[test]
fn resume_re_attaches_an_interrupted_loop_to_its_child_runs_instead_of_respawning_them() {
    local(async {
        let sources = [r#"
id: crashy-loop
name: crashy-loop
start: s
nodes:
  s: { type: start }
  loop:
    type: loop
    mode: while
    condition: "iteration < 3"
    body:
      graph:
        start: s
        nodes:
          s: { type: start }
          rec: { type: "custom:record", value: "=iteration" }
          hang: { type: "custom:hang", when: "iteration == 1" }
          e: { type: end }
        edges: [{ from: s, to: rec }, { from: rec, to: hang }, { from: hang, to: e }]
  e: { type: end }
edges: [{ from: s, to: loop }, { from: loop, to: e }]
"#];
        // Process 1: iteration 0 completes, iteration 1 dies inside 'hang'.
        let first = Lab::new(&sources);
        let run_id = first.engine.open("crashy-loop").await;
        let _driving = first.driving(&run_id);
        first.hung.clone().await;
        let before = first.state(&run_id).await;
        let interrupted = step(&before, 1);
        assert_eq!(interrupted.status, StepStatus::Running);
        assert_eq!(branches(interrupted), ["0", "1"]);
        assert_eq!(first.records.get(), 2);

        // Process 2: a fresh orchestrator over the same logs resumes the parent. The first one is only
        // pretending to be dead - it is this process, still heartbeating - so its run lease has to be
        // taken the way an operator would (a real crash lapses it on its own).
        let second = Lab::over(first.stores(), &sources);
        let orchestrator = &second.engine.orchestrator;
        orchestrator.break_lease(&run_id, true, true).await.unwrap();
        second
            .review_interrupted_child(&run_id, &interrupted.child_run_ids[1])
            .await;
        let state = orchestrator.run(&run_id).await.unwrap();
        ended(&state, RunStatus::Completed);
        assert_eq!(
            summary(&state),
            ["s:1:completed", "loop:1:cancelled", "loop:2:completed", "e:1:completed"]
        );

        let resumed = step(&state, 2);
        assert_eq!(children(resumed)[..2], children(interrupted));
        let links: Vec<_> = resumed
            .children
            .iter()
            .map(|child| {
                let (status, outcome) = (child.status.unwrap().as_str(), child.outcome.unwrap().as_str());
                (
                    child.branch.as_deref().unwrap(),
                    child.resumed == Some(true),
                    status,
                    outcome,
                )
            })
            .collect();
        assert_eq!(
            links,
            [
                ("0", true, "completed", "success"),
                ("1", true, "completed", "success"),
                ("2", false, "completed", "success"),
            ]
        );
        assert_includes(&data(resumed), json!({ "iterations": 3, "ok": true }));
        // Iteration 0 was not re-run and iteration 1 only re-attempted the step it died in.
        assert_eq!(second.records.get(), 1); // iteration 2 only
        let first_iteration = second.state(&resumed.child_run_ids[0]).await;
        assert_eq!(
            summary(&first_iteration),
            ["s:1:completed", "rec:1:completed", "hang:1:completed", "e:1:completed"]
        );
        let second_iteration = second.state(&resumed.child_run_ids[1]).await;
        assert_eq!(
            summary(&second_iteration),
            [
                "s:1:completed",
                "rec:1:completed",
                "hang:1:cancelled",
                "hang:2:completed",
                "e:1:completed",
            ]
        );
        assert_eq!(
            second_iteration.run.parent_step_run_id.as_deref(),
            Some(&*interrupted.id)
        );
        // Only three child runs exist in total: nothing was respawned.
        assert_eq!(second.stores().events.list_runs().await.unwrap().len(), 4);
    });
}

fn crashy_par() -> String {
    let branch = |value: &str| {
        format!(
            r#"{{ graph: {{ start: s, nodes: {{ s: {{ type: start }}, rec: {{ type: "custom:record", value: {value} }}, e: {{ type: end }} }}, edges: [{{ from: s, to: rec }}, {{ from: rec, to: e }}] }} }}"#
        )
    };
    let hanging = r#"{ graph: { start: s, nodes: { s: { type: start }, hang: { type: "custom:hang", when: "true" }, rec: { type: "custom:record", value: b }, e: { type: end } }, edges: [{ from: s, to: hang }, { from: hang, to: rec }, { from: rec, to: e }] } }"#;
    let (a, c) = (branch("a"), branch("c"));
    format!(
        "
id: crashy-par
name: crashy-par
start: s
nodes:
  s: {{ type: start }}
  par:
    type: parallel
    concurrency: 1
    branches:
      a: {a}
      b: {hanging}
      c: {c}
  e: {{ type: end }}
edges: [{{ from: s, to: par }}, {{ from: par, to: e }}]
"
    )
}

#[test]
fn resume_re_attaches_an_interrupted_parallel_step_to_finished_in_flight_and_not_yet_started_branches() {
    local(async {
        let source = crashy_par();
        let first = Lab::new(&[&source]);
        let run_id = first.engine.open("crashy-par").await;
        let _driving = first.driving(&run_id);
        first.hung.clone().await;
        let before = first.state(&run_id).await;
        let interrupted = step(&before, 1);
        assert_eq!(branches(interrupted), ["a", "b"]);

        let second = Lab::over(first.stores(), &[&source]);
        // See the loop case above: the "dead" interpreter is this process, so its lease is broken
        // explicitly rather than lapsing.
        let orchestrator = &second.engine.orchestrator;
        orchestrator.break_lease(&run_id, true, true).await.unwrap();
        second
            .review_interrupted_child(&run_id, &interrupted.child_run_ids[1])
            .await;
        let state = orchestrator.run(&run_id).await.unwrap();
        ended(&state, RunStatus::Completed);
        assert_eq!(
            summary(&state),
            ["s:1:completed", "par:1:cancelled", "par:2:completed", "e:1:completed"]
        );
        let resumed = step(&state, 2);
        let links: Vec<_> = resumed
            .children
            .iter()
            .map(|child| {
                (
                    child.branch.as_deref().unwrap(),
                    child.resumed == Some(true),
                    &*child.run_id,
                )
            })
            .collect();
        assert_eq!(
            links,
            [
                ("a", true, children(interrupted)[0]),
                ("b", true, children(interrupted)[1]),
                ("c", false, children(resumed)[2]),
            ]
        );
        assert_eq!(second.records.get(), 2); // b (after its hang step was re-attempted) and c
        assert_eq!(second.hangs.get(), 1); // b's second attempt only
        assert_eq!(second.stores().events.list_runs().await.unwrap().len(), 4);
    });
}

#[test]
fn does_not_re_attach_children_across_a_back_edge_revisit_of_the_same_node() {
    local(async {
        let lab = Lab::new(&[r#"
id: revisit
name: revisit
vars: { round: 0 }
start: s
nodes:
  s: { type: start }
  sub:
    type: loop
    mode: while
    condition: "iteration < 1"
    body:
      graph:
        start: s
        nodes: { s: { type: start }, rec: { type: "custom:record", value: x }, e: { type: end } }
        edges: [{ from: s, to: rec }, { from: rec, to: e }]
  bump: { type: set, vars: { round: "=vars.round + 1" } }
  e: { type: end }
edges:
  - { from: s, to: sub }
  - { from: sub, to: bump }
  - { from: bump, to: sub, when: "vars.round < 2" }
  - { from: bump, to: e }
"#]);
        let state = lab.run("revisit").await;
        ended(&state, RunStatus::Completed);
        let loops: Vec<_> = state.steps.values().filter(|step| step.node_id == "sub").collect();
        let attempts: Vec<_> = loops.iter().map(|step| step.attempt).collect();
        assert_eq!(attempts, [1, 1]);
        assert_ne!(loops[0].child_run_ids, loops[1].child_run_ids);
        let mut children = loops.iter().flat_map(|step| &step.children);
        assert!(children.all(|child| child.resumed != Some(true)));
        assert_eq!(lab.records.get(), 2);
    });
}

#[test]
fn cancels_a_running_loop() {
    local(async {
        let lab = Lab::new(&[r#"
id: forever
name: forever
start: s
nodes:
  s: { type: start }
  loop:
    type: loop
    mode: while
    condition: "true"
    maxIterations: 100000
    body:
      graph:
        start: s
        nodes: { s: { type: start }, r: { type: "custom:record", value: x }, e: { type: end } }
        edges: [{ from: s, to: r }, { from: r, to: e }]
  e: { type: end }
edges: [{ from: s, to: loop }, { from: loop, to: e }]
"#]);
        let run_id = lab.engine.open("forever").await;
        let done = lab.driving(&run_id);
        sleep(Duration::from_millis(50)).await;
        lab.cancel(&run_id, Some("test")).await;
        assert_eq!(done.await.unwrap().run.status, RunStatus::Cancelled);
    });
}

#[test]
fn cancelling_a_run_parked_in_pause_mode_closes_the_gate_step_and_drops_its_question() {
    local(async {
        let lab = Lab::with(&[GATED], |options| {
            options.human_input = Some(Rc::new(PausingHumanInput))
        });
        let orchestrator = &lab.engine.orchestrator;
        let parked = lab.run("gated").await;
        let run_id = &parked.run.id;
        ended(&parked, RunStatus::Paused);
        let pending = orchestrator.pending_inputs(Some(run_id), None).await.unwrap();
        let query = &pending[0];
        assert_includes(
            query,
            json!({ "runId": run_id, "kind": "decision", "question": "Ship it?" }),
        );

        lab.cancel(run_id, Some("operator gave up")).await;
        let state = lab.state(run_id).await;
        ended(&state, RunStatus::Cancelled);
        assert_eq!(state.run.outcome.unwrap().as_str(), "cancelled");
        let gate = step(&state, 1);
        assert_eq!((&*gate.node_id, gate.status), ("gate", StepStatus::Cancelled));
        assert_eq!(state.human_inputs[&query.id].answer, None);
        // The parked question is dropped, not left dangling for a later `orrery answer`.
        assert_eq!(orchestrator.pending_inputs(None, None).await.unwrap(), []);
        let answer = AnswerInput {
            request_id: query.id.clone(),
            answer: "approve".to_owned(),
            ..AnswerInput::default()
        };
        let refused = orchestrator.answer(answer).await.unwrap_err();
        assert!(refused.message().contains("no pending human input"));
        let types = lab.engine.types(run_id).await;
        assert_eq!(types[types.len() - 2..], ["step.cancelled", "run.cancelled"]);
        assert!(!types.contains(&"human.answered"));
    });
}

struct NeverAnswers(Rc<Cell<usize>>);

impl HumanInputPort for NeverAnswers {
    fn ask(&self, _: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        self.0.set(self.0.get() + 1);
        Ok(Promise::spawn(std::future::pending()))
    }
}

#[test]
fn cancel_unblocks_a_human_decision_even_when_the_port_ignores_the_signal() {
    local(async {
        let asked = Rc::new(Cell::new(0));
        let port = Rc::new(NeverAnswers(asked.clone()));
        let lab = Lab::with(
            &[r#"
id: ask
name: ask
start: s
nodes:
  s: { type: start }
  d:
    type: decision
    source: { kind: human, question: "Which way?" }
    options: [left, right]
  e: { type: end }
edges: [{ from: s, to: d }, { from: d, to: e }]
"#],
            |options| options.human_input = Some(port),
        );
        let run_id = lab.engine.open("ask").await;
        let done = lab.driving(&run_id);
        until(|| asked.get() == 1).await;
        lab.cancel(&run_id, None).await;
        let state = done.await.unwrap();
        ended(&state, RunStatus::Cancelled);
        assert_eq!(step(&state, 1).status, StepStatus::Cancelled);
    });
}

#[test]
fn parallel_for_each_orders_branches_by_depends_on_and_records_the_ones_a_failure_blocks() {
    local(async {
        // Each item's child records its slug; `c` waits for `b`, which waits for the failing `a`.
        let lab = Lab::new(&[
            r#"
id: dag
name: dag
vars:
  items:
    - { slug: a, fails: true, needs: [] }
    - { slug: b, fails: false, needs: [a] }
    - { slug: c, fails: false, needs: [b] }
    - { slug: d, fails: false, needs: [] }
start: s
nodes:
  s: { type: start }
  fan:
    type: parallel
    concurrency: 4
    failFast: false
    forEach:
      items: vars.items
      key: item.slug
      dependsOn: item.needs
      body: { workflow: item }
  e: { type: end }
edges: [{ from: s, to: fan }, { from: fan, to: e }]
"#,
            r#"
id: item
name: item
start: s
nodes:
  s: { type: start }
  r: { type: "custom:record", value: "vars.item.slug" }
  ok: { type: end, outcome: success }
  bad: { type: end, outcome: failure }
edges:
  - { from: s, to: r }
  - { from: r, to: bad, when: "item.fails" }
  - { from: r, to: ok }
"#,
        ]);
        let state = lab.run("dag").await;

        // a and d ran; b was blocked by a's failure and c by b's, so their children never existed.
        assert!(error(&state).contains("1 of 4 branches did not succeed (2 blocked by a dependency)"));
        assert_eq!(lab.records.get(), 2);
        let fan = step(&state, 1);
        assert_eq!(branches(fan), ["a", "d"]);
        assert_eq!(
            to_value(&fan.skipped_branches),
            json!([
                { "branch": "b", "reason": "dependency" },
                { "branch": "c", "reason": "dependency" },
            ])
        );
        assert_eq!(fan.result, None);
        // Every skip is in the log, so the whole fan-out is reconstructible.
        let events = lab.stores().events.read(&state.run.id).await.unwrap();
        let skips: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                OrreryEventPayload::BranchSkipped(skipped) => Some(&*skipped.branch),
                _ => None,
            })
            .collect();
        assert_eq!(skips, ["b", "c"]);
    });
}

#[test]
fn parallel_for_each_rejects_duplicate_branch_keys() {
    local(async {
        let lab = Lab::new(&[r#"
id: dup
name: dup
vars: { items: [{ slug: a }, { slug: a }] }
start: s
nodes:
  s: { type: start }
  fan:
    type: parallel
    forEach:
      items: vars.items
      key: item.slug
      body: { graph: { start: s, nodes: { s: { type: start }, e: { type: end } }, edges: [{ from: s, to: e }] } }
  e: { type: end }
edges: [{ from: s, to: fan }, { from: fan, to: e }]
"#]);
        let state = lab.run("dup").await;
        assert!(error(&state).contains("forEach.key is not unique ('a' appears twice)"));
    });
}

/// The text of `[]` is empty, which is no name to TypeScript.
#[test]
fn an_item_whose_workflow_or_work_item_is_an_empty_text_takes_the_body_and_has_none() {
    local(async {
        let lab = Lab::new(&[
            "{ id: child, name: child, start: s, nodes: { s: { type: start }, e: { type: end } }, edges: [{ from: s, to: e }] }",
            r#"
id: parent
name: parent
vars: { items: [{ flow: [], ticket: [] }] }
start: s
nodes:
  s: { type: start }
  fan:
    type: parallel
    forEach: { items: vars.items, workflow: item.flow, workItemId: item.ticket, body: { workflow: child } }
  e: { type: end }
edges: [{ from: s, to: fan }, { from: fan, to: e }]
"#,
        ]);
        let state = lab.run("parent").await;
        ended(&state, RunStatus::Completed);
        let child = lab.state(children(step(&state, 1))[0]).await;
        assert_eq!((&*child.run.workflow_id, child.run.work_item_id), ("child", None));
    });
}

#[test]
fn cancelling_a_run_that_is_not_live_closes_its_open_step_too() {
    local(async {
        let lab = Lab::new(&[GATED]);
        let run_id = lab.engine.open("gated").await;
        lab.engine.record(&run_id, RunStarted {}).await;
        lab.engine.step(&run_id, "step_g", "gate", "gate").await;
        let waiting = StepWaiting {
            detail: Some("hi_1".to_owned()),
            ..StepWaiting::new("step_g".to_owned(), "human-input".to_owned())
        };
        lab.engine.record(&run_id, waiting).await;
        lab.cancel(&run_id, Some("offline")).await;
        let state = lab.state(&run_id).await;
        ended(&state, RunStatus::Cancelled);
        assert_eq!(state.steps["step_g"].status, StepStatus::Cancelled);
        // Idempotent: a second cancel on a terminal run appends nothing.
        let before = lab.engine.types(&run_id).await;
        lab.cancel(&run_id, None).await;
        assert_eq!(lab.engine.types(&run_id).await, before);
    });
}

#[test]
fn a_bug_in_a_node_fails_its_step_and_the_run_as_an_exception_does_in_typescript() {
    local(async {
        let bug = Custom::new("custom:bug", async |_| panic!("no such field"));
        let source = "
id: bug
name: bug
start: s
nodes:
  s: { type: start }
  bug: { type: 'custom:bug' }
  done: { type: end }
edges: [{ from: s, to: bug }, { from: bug, to: done }]
";
        let engine = Engine::with([workflow(source)], |options| options.executors = Some(executors([bug])));
        let state = engine.start_and_run("bug", json!({})).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let error = state.run.error.unwrap();
        assert_eq!(
            (&*error.code, &*error.message),
            ("INTERNAL", "a bug in Orrery: no such field")
        );
    });
}

/// The payloads of a run's events of one type, as a log on disk has them.
async fn payloads(engine: &Engine, run_id: &str, wanted: OrreryEventType) -> Vec<Json> {
    let events = engine.orchestrator.stores().events.read(run_id).await.unwrap();
    let wanted = events.iter().filter(|event| event.event_type() == wanted);
    wanted
        .map(|event| parse(&stringify(event)).unwrap()["payload"].clone())
        .collect()
}

/// The runs that a step of `run_id` started, in that order.
async fn spawned_children(engine: &Engine, run_id: &str) -> Vec<String> {
    let spawned = payloads(engine, run_id, OrreryEventType::ChildSpawned).await;
    let ids = spawned.iter().map(|spawned| spawned["childRunId"].as_str().unwrap());
    ids.map(str::to_owned).collect()
}

#[test]
fn a_var_that_comes_to_nothing_takes_the_place_of_the_value_it_had() {
    let child = "
id: child
name: child
vars: { note: from-definition, count: 7 }
start: s
nodes:
  s: { type: start }
  look: { type: set, vars: { seen: '=vars.note', counted: '=vars.count' } }
  end: { type: end }
edges: [{ from: s, to: look }, { from: look, to: end }]
";
    let source = "
id: main
name: main
vars: { note: old, item: outer }
start: s
nodes:
  s: { type: start }
  first: { type: set, vars: { n: '=vars.never + 1', note: '=steps.s.result.nothing', kept: '=vars.note' } }
  route:
    type: set
    vars:
      small: '=vars.n < 3'
      again: '=vars.n + 1'
      noted: '=vars.note == null'
      steps: '=steps.first.result.data.n < 3'
  sub: { type: subworkflow, workflow: child, vars: { note: '=vars.note', count: '=vars.n' } }
  loop:
    type: loop
    mode: forEach
    items: '[steps.s.result.nothing, 1]'
    maxIterations: 5
    body:
      graph:
        start: b
        nodes: { b: { type: start }, see: { type: set, vars: { saw: '=vars.item' } }, e: { type: end } }
        edges: [{ from: b, to: see }, { from: see, to: e }]
  end: { type: end }
edges:
  - { from: s, to: first }
  - { from: first, to: route }
  - { from: route, to: sub }
  - { from: sub, to: loop }
  - { from: loop, to: end }
";
    local(async {
        let engine = Engine::new([workflow(source), workflow(child)]);
        let state = engine.start_and_run("main", json!({})).await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        // `n` is no number: no comparison with it holds, in vars or in the step's result, and JSON has
        // only `null` for it. `note` is nothing any more, and the log says no more about it.
        let route = json!({ "small": false, "again": null, "noted": true, "steps": false });
        let vars = payloads(&engine, &state.run.id, OrreryEventType::VarsSet).await;
        assert_eq!(
            vars,
            [
                json!({ "vars": { "n": null, "kept": "old" } }),
                json!({ "vars": route })
            ]
        );

        let [sub, nothing, one] = &spawned_children(&engine, &state.run.id).await[..] else {
            panic!("three children")
        };
        let mut started = Vec::new();
        for run_id in [sub, nothing, one] {
            let created = payloads(&engine, run_id, OrreryEventType::RunCreated).await.remove(0);
            started.push((created["vars"]["note"].clone(), created["vars"]["item"].clone()));
        }
        // The child has neither the parent's note nor its own definition's, and the item that is
        // nothing hides the var of its name.
        let expected = [
            (json!(null), json!("outer")),
            (json!(null), json!(null)),
            (json!(null), json!(1)),
        ];
        assert_eq!(started, expected);
        let seen = payloads(&engine, sub, OrreryEventType::VarsSet).await;
        assert_eq!(seen, [json!({ "vars": { "counted": null } })]);
    });
}

#[test]
fn a_child_that_was_given_up_and_then_taken_away_is_not_driven_again() {
    let source = "
id: fan
name: fan
start: s
nodes:
  s: { type: start }
  both:
    type: parallel
    join: any
    branches:
      a:
        graph:
          start: b
          nodes: { b: { type: start }, quick: { type: 'custom:quick' }, e: { type: end } }
          edges: [{ from: b, to: quick }, { from: quick, to: e }]
      b:
        graph:
          start: b
          nodes: { b: { type: start }, slow: { type: 'custom:slow' }, e: { type: end } }
          edges: [{ from: b, to: slow }, { from: slow, to: e }]
  end: { type: end }
edges: [{ from: s, to: both }, { from: both, to: end }]
";
    local(async {
        let (reached, reaching) = Promise::with_resolver();
        let (opened, open) = Promise::with_resolver();
        let slow_runs: Rc<RefCell<Vec<_>>> = Rc::default();
        let waits = reached.clone();
        let quick = Custom::new("custom:quick", move |_| {
            let waits = waits.clone();
            async move {
                waits.await;
                Ok(completed())
            }
        });
        let runs = slow_runs.clone();
        let slow = Custom::new("custom:slow", move |ctx| {
            runs.borrow_mut().push(ctx.run().clone());
            reaching.resolve(());
            let opened = opened.clone();
            async move {
                opened.await;
                Ok(completed())
            }
        });
        let engine = Engine::with([workflow(source)], |options| {
            options.executors = Some(executors([quick, slow]));
        });
        let run_id = engine.open("fan").await;
        let (orchestrator, driven) = (engine.orchestrator.clone(), run_id.clone());
        let done = Promise::spawn(async move { orchestrator.run(&driven).await });
        reached.await;
        // `a` decides the join, so `b` is told to stop; its step has not noticed when it is taken away.
        let taken = slow_runs.borrow()[0].clone();
        until(|| taken.abort.signal().aborted()).await;
        let leases = &engine.orchestrator.stores().leases;
        let lease = leases.force_release(&format!("run:{}", taken.id)).await.unwrap();
        assert!(lease.is_some());
        open.resolve(());

        let state = done.await.unwrap();
        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(state.run.error.unwrap().code, "RUN_LEASED");
        assert_eq!(slow_runs.borrow().len(), 1);
        let left = engine.orchestrator.get_state(&taken.id).await.unwrap();
        assert_eq!(left.run.status, RunStatus::Running);
    });
}

/// Live input with a bug where a run is attached.
struct Broken {
    port: Rc<LiveHumanInput>,
    released: Cell<usize>,
}

#[async_trait(?Send)]
impl LiveExecution for Broken {
    fn port(&self) -> &Rc<LiveHumanInput> {
        &self.port
    }
    fn execution_signal(&self, _: &str) -> AbortSignal {
        AbortController::new().signal()
    }
    async fn prepare_execution(&self, _: &str) -> Result<()> {
        panic!("no such field")
    }
    fn release_execution(&self, _: &str) {
        self.released.set(self.released.get() + 1);
    }
}

#[test]
fn a_bug_outside_of_any_step_gives_the_runs_lease_back() {
    local(async {
        let broken = Rc::new(Broken {
            port: Rc::new(LiveHumanInput::new("boot").unwrap()),
            released: Cell::new(0),
        });
        let live = broken.clone();
        let engine = Engine::with([workflow(GATED)], |options| options.live_input = Some(live));
        let run_id = engine.open("gated").await;
        for attempt in 1..=2 {
            let refused = engine.orchestrator.run(&run_id).await.unwrap_err();
            assert_eq!(refused.message(), "a bug in Orrery: no such field");
            assert_eq!(engine.orchestrator.stores().leases.list().await.unwrap(), []);
            assert_eq!(broken.released.get(), attempt);
        }
    });
}
