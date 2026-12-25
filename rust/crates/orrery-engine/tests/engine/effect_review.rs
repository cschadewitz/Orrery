//! Side-effect review (#357 phase 2): a step that may have acted and never reported an outcome is
//! never run again on its own. An operator's recorded review lets resume run it again, or ends the
//! run; duplicate, conflicting and stale reviews are refused or are no-ops, and nothing is written
//! by a refusal. From packages/engine/test/effect-review.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_admission::recovery_preview::{RecoveryPreviewOptions, preview_recovery};
use orrery_base::{ErrorCode, OrreryError, Promise, Result, json, system_clock};
use orrery_model::{
    EffectReviewDecision, MutationActor, OrreryEvent, OrreryEventPayload, OrreryEventType, RecoveryBlocker,
    RecoveryReadiness, RunStarted, RunState, RunStatus, StepEffectReviewed, StepStatus,
};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{
    AnswerInput, Orchestrator as _, OrchestratorControl as _, ReviewOptions, run_lease_resource,
};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{LeaseRequest, Stores, memory_stores};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::recovery::{resume_option, watched};
use crate::support::{Custom, Engine, completed, executors, workflow};

const WORKFLOW: &str = r#"
id: deploys
name: deploys
start: s
nodes:
  s: { type: start }
  deploy: { type: "custom:deploy" }
  approve: { type: gate, question: "Ship?", options: [ship] }
  e: { type: end }
edges: [{ from: s, to: deploy }, { from: deploy, to: approve }, { from: approve, to: e }]
"#;

const STEP: &str = "s_dep";

struct App {
    engine: Engine,
    stores: Stores,
    /// The step runs that deployed.
    deploys: Rc<RefCell<Vec<String>>>,
}

impl App {
    fn new() -> Self {
        Self::over(memory_stores(Some(system_clock())))
    }

    fn over(stores: Stores) -> Self {
        let deploys = Rc::new(RefCell::new(Vec::new()));
        let deployed = deploys.clone();
        let deploy = Custom::new("custom:deploy", move |ctx| {
            deployed.borrow_mut().push(ctx.step_id().to_owned());
            async { Ok(completed()) }
        });
        let engine = Engine::with([workflow(WORKFLOW)], |options| {
            options.clock = None;
            options.stores = stores.clone();
            options.executors = Some(executors([deploy]));
            options.human_input = Some(Rc::new(PausingHumanInput));
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
        });
        App {
            engine,
            stores,
            deploys,
        }
    }

    /// A run whose interpreter died inside `deploy`: started, never finished, lease long gone.
    async fn interrupted(&self) -> String {
        let run_id = self.engine.open("deploys").await;
        self.engine.record(&run_id, RunStarted {}).await;
        self.engine.step(&run_id, STEP, "deploy", "custom:deploy").await;
        run_id
    }

    async fn log(&self, run_id: &str) -> Vec<OrreryEvent> {
        self.stores.events.read(run_id).await.unwrap()
    }

    /// The errors of `resume` and `run`, which both refuse.
    async fn refused_to_drive(&self, run_id: &str) -> [OrreryError; 2] {
        let orchestrator = &self.engine.orchestrator;
        [
            orchestrator.resume(run_id).await.unwrap_err(),
            orchestrator.run(run_id).await.unwrap_err(),
        ]
    }

    async fn resume(&self, run_id: &str) -> RunState {
        self.engine.orchestrator.resume(run_id).await.unwrap()
    }

    async fn review(&self, run_id: &str, step: &str, decision: EffectReviewDecision) -> Result<RunState> {
        self.review_with(run_id, step, decision, ReviewOptions::default()).await
    }

    async fn review_with(
        &self,
        run_id: &str,
        step: &str,
        decision: EffectReviewDecision,
        options: ReviewOptions,
    ) -> Result<RunState> {
        let orchestrator = &self.engine.orchestrator;
        orchestrator.review_effect(run_id, step, decision, options).await
    }

    /// How many reviews were recorded.
    async fn reviews(&self, run_id: &str) -> usize {
        let log = self.log(run_id).await;
        let reviews = log
            .iter()
            .filter(|event| event.event_type() == OrreryEventType::StepEffectReviewed);
        reviews.count()
    }
}

fn note(text: &str) -> ReviewOptions {
    ReviewOptions {
        note: Some(text.to_owned()),
        ..ReviewOptions::default()
    }
}

fn code<T: std::fmt::Debug>(result: Result<T>) -> ErrorCode {
    result.unwrap_err().code().clone()
}

#[test]
fn an_interrupted_step_is_not_run_again_until_reviewed_then_resume_runs_it_once() {
    local(async {
        let app = App::new();
        let run_id = app.interrupted().await;
        let before = app.log(&run_id).await;
        for refused in app.refused_to_drive(&run_id).await {
            assert_eq!(*refused.code(), ErrorCode::EffectReviewRequired);
            assert_includes(
                &refused.details(),
                json!({ "runId": run_id, "stepRunId": STEP, "nodeId": "deploy" }),
            );
        }
        // Refused before anything was written or run, and no lease is left behind.
        assert_eq!(app.log(&run_id).await, before);
        assert!(app.deploys.borrow().is_empty());
        let lease = app.stores.leases.get(&run_lease_resource(&run_id)).await.unwrap();
        assert_eq!(lease, None);

        let options = ReviewOptions {
            actor: Some(MutationActor::new("casey".to_owned())),
            ..note("the deploy never reached the target")
        };
        let reviewed = app.review_with(&run_id, STEP, EffectReviewDecision::RunAgain, options);
        let reviewed = reviewed.await.unwrap();
        assert_includes(
            &reviewed.steps[STEP].effect_review,
            json!({
                "decision": "run-again",
                "note": "the deploy never reached the target",
                "actor": { "principalId": "casey" },
            }),
        );
        let state = app.resume(&run_id).await;
        assert_eq!(state.run.status, RunStatus::Paused); // at the gate, after deploy ran again
        assert_eq!(app.deploys.borrow().len(), 1);
        assert_eq!(state.steps[STEP].status, StepStatus::Cancelled);
    });
}

#[test]
fn a_repeated_review_is_a_no_op_and_a_different_decision_or_a_stale_step_is_refused() {
    local(async {
        let app = App::new();
        let run_id = app.interrupted().await;
        app.review(&run_id, STEP, EffectReviewDecision::RunAgain).await.unwrap();
        let once = app.log(&run_id).await;
        // A retried request (a reconnect that resent it) records nothing new.
        app.review(&run_id, STEP, EffectReviewDecision::RunAgain).await.unwrap();
        assert_eq!(app.log(&run_id).await, once);
        let refused = app
            .review(&run_id, STEP, EffectReviewDecision::Abandon)
            .await
            .unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::RunState);
        assert_includes(&refused.details(), json!({ "decision": "run-again" }));
        let refused = app.review(&run_id, "s_nope", EffectReviewDecision::RunAgain).await;
        assert_eq!(code(refused), ErrorCode::RunState);
        // Once resumed past it, a review of a step that settled is stale and refused.
        let state = app.resume(&run_id).await;
        let mut steps = state.step_order.iter();
        let next = steps.find(|id| state.steps[*id].node_id == "deploy" && *id != STEP);
        let refused = app.review(&run_id, next.unwrap(), EffectReviewDecision::RunAgain).await;
        assert_eq!(code(refused), ErrorCode::RunState);
        assert_eq!(app.reviews(&run_id).await, 1);
    });
}

#[test]
fn a_step_paused_on_purpose_needs_no_review_and_answering_and_resuming_works_as_before() {
    local(async {
        let app = App::new();
        let paused = app.engine.start_and_run("deploys", json!({})).await;
        let run_id = &paused.run.id;
        assert_eq!(paused.run.status, RunStatus::Paused);
        let gate = paused.step_order.last().unwrap();
        assert!(paused.steps[gate].parked);
        let refused = app.review(run_id, gate, EffectReviewDecision::RunAgain).await;
        assert_eq!(code(refused), ErrorCode::RunState);
        let orchestrator = &app.engine.orchestrator;
        let requests = orchestrator.pending_inputs(Some(run_id), None).await.unwrap();
        let answer = AnswerInput {
            request_id: requests[0].id.clone(),
            answer: "ship".to_owned(),
            run_id: Some(run_id.clone()),
            ..AnswerInput::default()
        };
        orchestrator.answer(answer).await.unwrap();
        assert_eq!(app.resume(run_id).await.run.status, RunStatus::Completed);
    });
}

#[test]
fn abandon_ends_the_run_cancelled_and_nothing_runs_the_step_again() {
    local(async {
        let app = App::new();
        let run_id = app.interrupted().await;
        let options = note("rolled back by hand");
        let state = app.review_with(&run_id, STEP, EffectReviewDecision::Abandon, options);
        assert_eq!(state.await.unwrap().run.status, RunStatus::Cancelled);
        let events = app.log(&run_id).await;
        let cancelled = events.iter().find_map(|event| match &event.payload {
            OrreryEventPayload::RunCancelled(cancelled) => Some(cancelled),
            _ => None,
        });
        assert_eq!(
            cancelled.unwrap().reason.as_deref(),
            Some("abandoned after side-effect review")
        );
        // The same review again is safe; resuming an ended run runs nothing.
        app.review(&run_id, STEP, EffectReviewDecision::Abandon).await.unwrap();
        assert_eq!(app.log(&run_id).await, events);
        assert!(app.deploys.borrow().is_empty());
    });
}

#[test]
fn an_abandon_decision_forbids_replay_on_its_own_even_when_the_cancellation_never_landed() {
    local(async {
        let app = App::new();
        let run_id = app.interrupted().await;
        // The process recorded the decision and died before ending the run.
        let abandoned = StepEffectReviewed::new(STEP.to_owned(), EffectReviewDecision::Abandon);
        app.engine.record(&run_id, abandoned).await;
        let before = app.log(&run_id).await;
        let state = app.engine.orchestrator.get_state(&run_id).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Running);
        for refused in app.refused_to_drive(&run_id).await {
            assert_eq!(*refused.code(), ErrorCode::EffectAbandoned);
            assert_includes(&refused.details(), json!({ "runId": run_id, "stepRunId": STEP }));
        }
        assert_eq!(app.log(&run_id).await, before);
        assert!(app.deploys.borrow().is_empty());
        let preview = preview_recovery(&app.stores, &run_id, RecoveryPreviewOptions::default()).await;
        let resume = resume_option(preview.unwrap());
        assert_eq!(resume.readiness, RecoveryReadiness::Blocked);
        assert_eq!(resume.blockers, [RecoveryBlocker::EffectAbandoned]);
        // A "run again" cannot overturn it; the same abandon again finishes ending the run.
        let refused = app.review(&run_id, STEP, EffectReviewDecision::RunAgain).await;
        assert_eq!(code(refused), ErrorCode::RunState);
        let ended = app.review(&run_id, STEP, EffectReviewDecision::Abandon).await.unwrap();
        assert_eq!(ended.run.status, RunStatus::Cancelled);
        assert_eq!(app.reviews(&run_id).await, 1);
        assert!(app.deploys.borrow().is_empty());
    });
}

#[test]
fn a_resume_competing_with_an_abandon_cannot_slip_in_since_the_decision_and_the_cancel_share_one_lease() {
    local(async {
        let stores = memory_stores(Some(system_clock()));
        let run_id = App::over(stores.clone()).interrupted().await;
        let competitor = App::over(stores.clone());
        let competing = Rc::new(RefCell::new(Vec::new()));
        // Right after the decision is appended, before the run is ended, another interpreter tries to
        // drive the run. It cannot take the lease until the abandon has ended the run.
        let (started, orchestrator) = (competing.clone(), competitor.engine.orchestrator.clone());
        let stores = watched(&stores, move |event| {
            if event.event_type() != OrreryEventType::StepEffectReviewed {
                return;
            }
            let (own, id) = (orchestrator.clone(), event.run_id.clone());
            let resumed = Promise::start(async move { own.resume(&id).await });
            let (own, id) = (orchestrator.clone(), event.run_id.clone());
            let driven = Promise::start(async move { own.run(&id).await });
            started.borrow_mut().extend([resumed, driven]);
        });
        let app = App::over(stores.clone());
        let state = app.review(&run_id, STEP, EffectReviewDecision::Abandon).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Cancelled);
        let competing = competing.take();
        assert_eq!(competing.len(), 2);
        for outcome in competing {
            assert_eq!(outcome.await.unwrap().run.status, RunStatus::Cancelled);
        }
        assert!(competitor.deploys.borrow().is_empty());
        assert!(app.deploys.borrow().is_empty());
        let types = app.engine.types(&run_id).await;
        assert_eq!(
            types[types.len() - 3..],
            ["step.effect.reviewed", "step.cancelled", "run.cancelled"]
        );
    });
}

#[test]
fn a_review_is_refused_while_another_interpreter_holds_the_run() {
    local(async {
        let app = App::new();
        let run_id = app.interrupted().await;
        let request = LeaseRequest {
            resource: run_lease_resource(&run_id),
            holder: "elsewhere".to_owned(),
            ttl_ms: Some(60_000),
            note: None,
        };
        app.stores.leases.acquire(request).await.unwrap();
        let before = app.log(&run_id).await;
        let refused = app.review(&run_id, STEP, EffectReviewDecision::RunAgain).await;
        assert_eq!(code(refused), ErrorCode::RunLeased);
        // Driving is refused for the lease, not for the review: the step is that interpreter's.
        let refused = app.engine.orchestrator.resume(&run_id).await;
        assert_eq!(code(refused), ErrorCode::RunLeased);
        assert_eq!(app.log(&run_id).await, before);
    });
}
