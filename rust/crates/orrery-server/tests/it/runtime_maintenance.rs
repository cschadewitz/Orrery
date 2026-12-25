//! Real authenticated runtime proof; synthetic local execution is not signed Mac acceptance. From
//! packages/daemon/test/runtime-maintenance.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortController, Json, JsonObject, OrreryError, Promise, Result, Work, json};
use orrery_model::admission_retry::RetryOptions;
use orrery_model::submission::{DirectAdmissionAuthority, DirectAdmissionCommand, RunAdmissionVerifier};
use orrery_model::{GateOption, HumanInputLiveIdentity, MutationActor, OrreryEvent};
use orrery_protocol::RuntimeActivityReason as Reason;
use orrery_run::human_input::{HumanInputKind, HumanInputPort as _, HumanInputQuery};
use orrery_run::live_input::{
    LiveAnswer, LiveAnswerAuthority, LiveDecisionTarget, LiveExecution as _, LiveInputBinding, LiveInputOwner,
};
use orrery_run::model::EventDraft;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::settle;

use super::runtime_fixture::{Fixture, Options, runtime_fixture};
use super::support::run;
use super::watched_stores::Barrier;

async fn fixture() -> Fixture {
    runtime_fixture(Options::default()).await
}

#[track_caller]
fn assert_ok(response: &Json) {
    assert_eq!(response["ok"], json!(true), "{response:?}");
}

#[track_caller]
fn assert_refused(response: &Json) {
    assert_eq!(response["ok"], json!(false), "{response:?}");
}

#[track_caller]
fn assert_outcome(response: &Json, outcome: &str) {
    assert_ok(response);
    assert_eq!(response["result"]["outcome"], json!(outcome), "{response:?}");
}

/// That the daemon cannot be prepared, and counts at least `reason`.
#[track_caller]
fn assert_blocked_with(response: &Json, reason: &str) {
    assert_outcome(response, "blocked");
    let active = response["result"]["active"].as_array().unwrap();
    assert!(active.contains(&json!(reason)), "{response:?}");
}

/// That the daemon cannot be prepared for `reason` alone.
#[track_caller]
fn assert_blocked_by(response: &Json, reason: &str) {
    assert_outcome(response, "blocked");
    assert_eq!(response["result"]["active"], json!([reason]));
}

#[track_caller]
fn assert_closed<T: std::fmt::Debug>(answer: Result<T>) {
    let refused = answer.unwrap_err();
    assert!(refused.message().contains("closed"), "{refused:?}");
}

fn flow() -> StartRunOptions {
    StartRunOptions {
        workflow_id: Some("flow".to_owned()),
        ..StartRunOptions::default()
    }
}

async fn start(f: &Fixture) -> Json {
    f.call("runs.start", json!({ "workflowId": "flow" })).await
}

/// Until nothing is counted any more.
async fn until_idle(f: &Fixture) {
    orrery_testkit::until(|| f.active().is_empty()).await;
}

#[test]
fn durable_closure_blocks_new_admission_while_existing_completion_remains_usable() {
    run(async {
        let (admission, existing) = (Rc::new(Cell::new(true)), Rc::new(Cell::new(true)));
        let (new_open, old_open) = (admission.clone(), existing.clone());
        let f = runtime_fixture(Options {
            gated: true,
            new_admission_open: Some(Rc::new(move || Ok(new_open.get()))),
            existing_work_open: Some(Rc::new(move || Ok(old_open.get()))),
            ..Options::default()
        });
        let f = f.await;
        let started = start(&f).await;
        assert_ok(&started);
        let run_id = started["result"]["runId"].as_str().unwrap();
        admission.set(false);
        assert_refused(&start(&f).await);
        assert_ok(&f.call("runs.get", json!({ "runId": run_id })).await);
        let inputs = f.app.orchestrator.pending_inputs(Some(run_id), None).await.unwrap();
        let answer = json!({ "runId": run_id, "requestId": inputs[0].id, "optionId": "finish" });
        assert_ok(&f.call("inputs.answer", answer).await);
        existing.set(false);
        assert_refused(&f.call("runs.get", json!({ "runId": run_id })).await);
        assert_ok(&f.hello().await);
        f.close().await;
    });
}

#[test]
fn a_failed_durable_admission_observer_refuses_new_work_without_breaking_completion() {
    run(async {
        let f = runtime_fixture(Options {
            new_admission_open: Some(Rc::new(|| Err(OrreryError::plain("Lost root authority")))),
            ..Options::default()
        });
        let f = f.await;
        assert_refused(&start(&f).await);
        assert_ok(&f.call("runs.list", json!({})).await);
        f.close().await;
    });
}

fn offers_the_proof(hello: &Json) -> bool {
    assert_ok(hello);
    let methods = hello["result"]["methods"].as_array().unwrap();
    methods.contains(&json!("maintenance.runtime"))
}

#[test]
fn advertises_only_complete_authenticated_serving_bindings_and_rejects_mismatched_composition() {
    run(async {
        let full = fixture().await;
        assert!(offers_the_proof(&full.hello().await));
        full.close().await;
        let mismatched = [
            Options {
                omit_requests: true,
                ..Options::default()
            },
            Options {
                wrong_control: true,
                ..Options::default()
            },
            Options {
                wrong_credentials: true,
                ..Options::default()
            },
            Options {
                invalid_identity: true,
                ..Options::default()
            },
        ];
        for options in mismatched {
            let f = runtime_fixture(options).await;
            assert!(!offers_the_proof(&f.hello().await));
            assert_refused(&f.prepare().await);
            f.close().await;
        }
    });
}

#[test]
fn binds_workspace_instance_and_process_and_the_owner_grant_refusing_legacy_or_foreign_resume() {
    run(async {
        let f = fixture().await;
        let others = [
            ("processId", json!(std::process::id() + 1)),
            ("instanceId", json!(random_uuid())),
            ("workspaceId", json!(random_uuid())),
        ];
        for (field, other) in others {
            let mut target = f.target.clone();
            target[field] = other;
            assert_refused(&f.prepare_for("owner", &target).await);
        }
        let prepare = json!({ "action": "prepare", "token": "owner", "target": f.target });
        let viewed = f.call_as(&f.viewer.token, "maintenance.runtime", prepare).await;
        assert_refused(&viewed);
        assert_eq!(viewed["error"]["code"], json!("AUTH_FORBIDDEN"));
        let held = f.prepare().await;
        assert_outcome(&held, "held");
        assert_eq!(held["result"]["proof"], json!("runtime-v1"));
        assert_eq!(held["result"]["target"], f.target);
        assert_eq!(held["result"]["active"], json!([]));
        assert_refused(&start(&f).await);
        let legacy = json!({ "action": "resume", "token": "update-owner" });
        assert_refused(&f.call("maintenance", legacy).await);
        assert_refused(&f.resume_for("foreign").await);
        assert_outcome(&f.resume().await, "released");
        assert_ok(&start(&f).await);
        f.close().await;
    });
}

#[test]
fn counts_attached_execution_before_its_first_await_and_fences_every_new_execution_after_acquisition() {
    run(async {
        let f = fixture().await;
        let engine = &f.app.orchestrator;
        let id = engine.start_run(flow(), None).await.unwrap();
        // The first thing a run reads is its own log.
        let reading = f.hooks.stores.events.hold();
        let (driven, run_id) = (engine.clone(), id.clone());
        let driving = Promise::spawn(async move { driven.run(&run_id).await });
        reading.entered.passed().await;
        assert_blocked_with(&f.prepare().await, "execution");
        reading.finish.release();
        driving.await.unwrap();
        assert_outcome(&f.prepare().await, "held");
        assert_closed(engine.run(&id).await);
        // The TypeScript also tries `attachContinuation` here, which the engine does not have yet.
        assert_outcome(&f.resume().await, "released");
        f.close().await;
    });
}

#[test]
fn retains_renewal_activity_through_the_full_current_origin_operation_and_its_late_completion() {
    run(async {
        let f = fixture().await;
        let engine = f.app.orchestrator.clone();
        let started = StartRunOptions {
            actor: Some(owner_of(&f)),
            ..flow()
        };
        let id = engine.start_run(started, None).await.unwrap();
        f.ownership.record(&id, "runtime-owner").unwrap();
        f.ownership.flush(&id).await.unwrap();
        let (entered, done) = (Barrier::default(), Barrier::default());
        let operation = {
            let (runtime, id, entered, done) = (f.runtime.clone(), id.clone(), entered.clone(), done.clone());
            Promise::spawn(async move {
                let work = async || {
                    entered.release();
                    done.passed().await;
                    engine.get_state(&id).await
                };
                runtime
                    .with_resume_authority(&id, None, Box::new(|| Box::pin(work())))
                    .await
            })
        };
        entered.passed().await;
        assert_blocked_with(&f.prepare().await, "renewal");
        done.release();
        operation.await.unwrap();
        assert_outcome(&f.prepare().await, "held");
        assert_closed(f.runtime.check_resume_authority(&id, None).await);
        assert_outcome(&f.resume().await, "released");
        f.close().await;
    });
}

fn owner_of(f: &Fixture) -> MutationActor {
    MutationActor {
        principal_id: "runtime-owner".to_owned(),
        credential_id: Some(f.owner.credential.id.clone()),
        via: None,
    }
}

/// The owner, who may admit anything.
struct Admitting {
    workspace_id: String,
    actor: MutationActor,
    ownership: orrery_auth::ownership::OwnershipStore,
}

#[async_trait(?Send)]
impl DirectAdmissionAuthority for Admitting {
    fn workspace_id(&self) -> &str {
        &self.workspace_id
    }
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, _: &DirectAdmissionCommand) -> Result<()> {
        Ok(())
    }
    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        self.ownership.record(run_id, "runtime-owner")?;
        self.ownership.flush(run_id).await
    }
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for Admitting {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        self.ownership.verify(run_id, "runtime-owner").await
    }
}

#[test]
fn counts_queued_receipt_verification_separately_from_detached_execution_after_verification_settles() {
    run(async {
        let f = fixture().await;
        let running = f.hooks.run.hold();
        let authority = Admitting {
            workspace_id: f.identity.workspace_id.clone(),
            actor: owner_of(&f),
            ownership: f.ownership.clone(),
        };
        let command = DirectAdmissionCommand {
            workflow_id: "flow".to_owned(),
            ..DirectAdmissionCommand::default()
        };
        let retry = RetryOptions {
            idempotency_key: Some("runtime-queue".to_owned()),
        };
        // Immediately after the admission is answered, its dispatch is still queued.
        f.admissions
            .admit_retry(&command, retry, Rc::new(authority))
            .await
            .unwrap();
        assert!(f.active().contains(&Reason::Dispatch));
        running.entered.passed().await;
        settle().await;
        assert_blocked_with(&f.prepare().await, "execution");
        running.finish.release();
        f.admissions.close().await;
        // The execution lifetime is distinct from #534 verification shutdown drainage.
        until_idle(&f).await;
        assert_outcome(&f.prepare().await, "held");
        f.resume().await;
        f.close().await;
    });
}

#[test]
fn counts_continuation_recovery_before_asynchronous_discovery_and_defers_timer_entry_while_fenced() {
    run(async {
        let f = fixture().await;
        let discovering = f.hooks.locators.hold();
        let recovery = f.recovery();
        let recovering = Promise::spawn({
            let recovery = recovery.clone();
            async move { recovery.recover().await }
        });
        discovering.entered.passed().await;
        assert_blocked_by(&f.prepare().await, "recovery");
        discovering.finish.release();
        recovering.await.unwrap();
        assert_outcome(&f.prepare().await, "held");
        recovery.recover().await.unwrap();
        assert_eq!(f.discovered.get(), 1);
        assert_closed(f.continuations.recover_batch(async |_| Ok(None)).await);
        f.resume().await;
        f.close().await;
    });
}

#[test]
fn refuses_release_when_a_serving_producer_binding_changes_keeping_admissions_fenced() {
    run(async {
        let f = fixture().await;
        assert_outcome(&f.prepare().await, "held");
        let bound = &f.app.orchestrator.runtime_activity;
        let prior = bound.get();
        bound.set(None);
        assert_refused(&f.resume().await);
        assert_refused(&start(&f).await);
        bound.set(prior);
        assert_outcome(&f.resume().await, "released");
        f.close().await;
    });
}

/// The run of a callback that nothing else drives.
struct Owner;

#[async_trait(?Send)]
impl LiveInputOwner for Owner {
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()> {
        operation().await
    }
    async fn emit_owned(&self, _: EventDraft) -> Result<OrreryEvent> {
        Err(OrreryError::plain("no answer is recorded here"))
    }
}

/// Lets the owner answer once `asked` was told.
struct Answering {
    actor: MutationActor,
    entered: Barrier,
    done: Barrier,
}

#[async_trait(?Send)]
impl LiveAnswerAuthority for Answering {
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, _: &LiveDecisionTarget, _: bool) -> Result<()> {
        self.entered.release();
        self.done.passed().await;
        Ok(())
    }
}

fn answering() -> Answering {
    Answering {
        actor: MutationActor::new("runtime-owner".to_owned()),
        entered: Barrier::default(),
        done: Barrier::default(),
    }
}

#[test]
fn counts_live_callbacks_and_keeps_an_answer_counted_after_cancellation_removes_the_pending_prompt() {
    run(async {
        let f = fixture().await;
        let abort = AbortController::new();
        let identity = json!({
            "instanceId": f.identity.instance_id,
            "sessionId": "session",
            "turnId": "turn",
            "invocationId": "invocation",
        });
        let identity: HumanInputLiveIdentity = orrery_js::json::from_value(identity).unwrap();
        let target = LiveDecisionTarget {
            identity: identity.clone(),
            run_id: "synthetic-run".to_owned(),
            step_run_id: "step".to_owned(),
            request_id: "permission".to_owned(),
        };
        let port = f.runtime.port().clone();
        let asked = port.ask(Rc::new(HumanInputQuery {
            run_id: target.run_id.clone(),
            step_run_id: target.step_run_id.clone(),
            request_id: target.request_id.clone(),
            kind: HumanInputKind::Permission,
            question: "Continue?".to_owned(),
            options: vec![GateOption::new("allow".to_owned(), "Allow".to_owned())],
            permission_options: None,
            elicitation: None,
            context: JsonObject::new(),
            presentation: RefCell::default(),
            signal: None,
            answer_note: RefCell::default(),
            live: RefCell::new(Some(LiveInputBinding {
                identity,
                signal: abort.signal(),
                owner: Rc::new(Owner),
            })),
            on_note: None,
        }));
        let asked = asked.unwrap();
        assert_blocked_by(&f.prepare().await, "callback");
        let answer = LiveAnswer {
            target,
            option_id: "allow".to_owned(),
            note: None,
            standing: false,
        };
        let authority = answering();
        let (entered, done) = (authority.entered.clone(), authority.done.clone());
        let answered = Promise::spawn({
            let (port, answer) = (port.clone(), answer.clone());
            async move { port.answer(answer, &authority, None).await }
        });
        entered.passed().await;
        abort.abort("the turn ended");
        assert_eq!(asked.await.unwrap(), None);
        assert_eq!(port.pending_count(), 0);
        assert_blocked_by(&f.prepare().await, "callback");
        done.release();
        assert!(answered.await.is_err());
        assert_outcome(&f.prepare().await, "held");
        assert_closed(port.answer(answer, &answering(), None).await);
        f.resume().await;
        f.close().await;
    });
}

#[test]
fn counts_request_dispatch_through_post_execution_settlement_after_its_rpc_has_returned() {
    run(async {
        let f = fixture().await;
        let settling = f.hooks.settle.hold();
        let submitted = f
            .call("requests.submit", json!({ "title": "Request", "body": "Task" }))
            .await;
        assert_ok(&submitted);
        assert_eq!(submitted["result"]["state"], json!("accepted"));
        settling.entered.passed().await;
        assert_eq!(f.app.orchestrator.attached_execution_count(), 0);
        assert_blocked_by(&f.prepare().await, "dispatch");
        settling.finish.release();
        until_idle(&f).await;
        assert_outcome(&f.prepare().await, "held");
        f.resume().await;
        f.close().await;
    });
}

#[test]
fn refuses_acquisition_while_a_handler_is_already_admitted_and_denies_arrivals_behind_the_fence() {
    run(async {
        let f = Rc::new(fixture().await);
        let listing = f.hooks.stores.list_runs.hold();
        let asked = Promise::spawn({
            let f = f.clone();
            async move { f.call("runs.list", json!({})).await }
        });
        listing.entered.passed().await;
        assert_blocked_by(&f.prepare().await, "rpc");
        listing.finish.release();
        asked.await;
        assert_outcome(&f.prepare().await, "held");
        assert_refused(&f.call("runs.list", json!({})).await);
        f.resume().await;
        f.close().await;
    });
}
