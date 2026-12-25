//! From packages/daemon/test/continuation-admission-runtime.test.ts: real file stores, registered
//! claims, generation capture and interpreter. Only the credential runtime is a labelled fixture.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_admission::continuation_admission::ContinuationEntry;
use orrery_admission::launch::{LaunchSelection, Launches};
use orrery_auth::engine::EngineSource;
use orrery_auth::errors::auth_forbidden;
use orrery_auth::guard::{Authorizer, AuthorizerOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, Principal, RunScope};
use orrery_base::{ErrorCode, Json, OrreryError, Promise, Result, json};
use orrery_control::continuation_admission::*;
use orrery_control::runtime_activity::{ActivitySnapshot, RuntimeActivity};
use orrery_model::admission_retry::{RetryOptions, RetryResult};
use orrery_model::continuation_admission::*;
use orrery_model::*;
use orrery_protocol::RuntimeActivityReason;
use orrery_run::model::EventDraft;
use orrery_run::orchestrator::{Orchestrator, OrchestratorControl, StartRunOptions, run_lease_resource};
use orrery_store::{Lease, LeaseRequest, file_stores};
use orrery_testkit::{TempWorkspace, assert_includes, local, until};
use pretty_assertions::assert_eq;

use crate::support::code;
use crate::support::continuations::*;
use crate::support::launches::generate;
use crate::support::people::{Resumer, actor, principal, scope};
use crate::support::runs::{Runs, of_type};
use crate::support::seam::{Latch, Seam};
use crate::support::stores::Watched;

const NOTE: &str = "private-rationale-SECRET";

type Scheduled = Rc<RefCell<Vec<Box<dyn FnOnce()>>>>;

struct Fixture {
    dir: TempWorkspace,
    stores: Watched,
    orc: Rc<Runs>,
    run: String,
    token: String,
    command: ContinuationCommand,
    model: Rc<ContinuationAdmissionModel>,
    access: ContinuationAccess,
    /// Who asks now, and each time that is asked.
    principal: Rc<RefCell<Principal>>,
    current: Rc<Seam<(), Principal>>,
    work: Rc<Work>,
    wrapper: Rc<Wrapper>,
    activity: Option<RuntimeActivity>,
    scheduled: Scheduled,
}

async fn fixture() -> Fixture {
    fixture_with(None).await
}

async fn fixture_with(activity: Option<RuntimeActivity>) -> Fixture {
    let dir = TempWorkspace::new();
    let stores = Watched::over(file_stores(&directory(&dir), None, None).unwrap());
    let wrapper = Rc::new(Wrapper::default());
    let work = Work::new(wrapper.held.clone());
    let orc = orchestrator(&stores.stores, WORKFLOW, work.executors());
    let generations = generate(&orc, json!({ "agents": [] })).await;
    let launch = generations
        .capture_launch(LaunchSelection::workflow("continuation"))
        .await
        .unwrap();
    let alice = actor("alice", "credential");
    let options = StartRunOptions {
        actor: Some(alice.clone()),
        ..StartRunOptions::default()
    };
    let run = launch.start_run(options).await.unwrap();
    assert_eq!(orc.run(&run).await.unwrap().run.status, RunStatus::Paused);

    let permissions = [
        Permission::RunsRead,
        Permission::RunsControl,
        Permission::InputsAnswer,
        Permission::RunsStart,
    ];
    let owned = scope("continuation", RunScope::Owned);
    let principal = Rc::new(RefCell::new(principal(
        "alice",
        Some("credential"),
        &permissions,
        owned,
    )));
    let ownership = OwnershipStore::open(dir.join("ownership.json")).unwrap();
    ownership.record(&run, "alice").unwrap();
    ownership.flush(&run).await.unwrap();
    let current: Rc<Seam<(), Principal>> = Rc::default();
    let access = ContinuationAccess {
        current: {
            let (principal, current) = (principal.clone(), current.clone());
            Rc::new(move || {
                let (now, current) = (principal.borrow().clone(), current.clone());
                Box::pin(async move { current.call((), async move { Ok(now) }).await })
            })
        },
        workspace_id: "workspace".to_owned(),
        authorizer: Authorizer::new(AuthorizerOptions::new(EngineSource::new(orc.clone()), ownership)),
        execution_authority: Some(Resumer::new(alice)),
    };
    if let Some(activity) = &activity {
        orc.engine.runtime_activity.set(Some(Rc::new(activity.clone())));
    }
    let scheduled = Scheduled::default();
    let boot = Boot {
        dir: &dir,
        stores: &stores,
        wrapper: &wrapper,
        activity: &activity,
        scheduled: Some(&scheduled),
    };
    let model = boot.with(orc.clone());
    let token = model
        .expected_boundary(&run, access.clone())
        .await
        .unwrap()
        .expect("a boundary");
    let state = orc.get_state(&run).await.unwrap();
    let command = ContinuationCommand {
        run_id: run.clone(),
        expected_boundary: token.clone(),
        decision: Some(ContinuationDecision {
            request_id: state.human_inputs.values().next().unwrap().id.clone(),
            option_id: "go".to_owned(),
            note: Some(NOTE.to_owned()),
        }),
    };
    Fixture {
        dir,
        stores,
        orc,
        run,
        token,
        command,
        model,
        access,
        principal,
        current,
        work,
        wrapper,
        activity,
        scheduled,
    }
}

struct Boot<'a> {
    dir: &'a TempWorkspace,
    stores: &'a Watched,
    wrapper: &'a Rc<Wrapper>,
    activity: &'a Option<RuntimeActivity>,
    /// Where scheduled work waits. `None`: the model schedules it itself.
    scheduled: Option<&'a Scheduled>,
}

impl Boot<'_> {
    fn with(self, orc: Rc<Runs>) -> Rc<ContinuationAdmissionModel> {
        let schedule = self
            .scheduled
            .cloned()
            .map(|scheduled| -> Schedule { Rc::new(move |work| scheduled.borrow_mut().push(work)) });
        let parts = Parts {
            dir: directory(self.dir),
            execution: self.stores.stores.execution.clone(),
            execution_runtime: self.wrapper.clone(),
            runtime_activity: self.activity.clone(),
            schedule,
        };
        model(orc, parts)
    }
}

type Admitted = Result<RetryResult<ContinuationReceipt>>;

impl Fixture {
    fn booting(&self) -> Boot<'_> {
        Boot {
            dir: &self.dir,
            stores: &self.stores,
            wrapper: &self.wrapper,
            activity: &self.activity,
            scheduled: Some(&self.scheduled),
        }
    }

    /// Another model over the same stores: the daemon after a restart, or a second one.
    fn boot(&self) -> Rc<ContinuationAdmissionModel> {
        self.booting().with(self.orc.clone())
    }

    fn dispatch(&self) {
        for work in self.scheduled.take() {
            work();
        }
    }

    /// Admit as it goes on by itself.
    fn admitting(&self, model: &Rc<ContinuationAdmissionModel>, key: &str) -> Promise<Admitted> {
        let (model, command, access) = (model.clone(), self.command.clone(), self.access.clone());
        let retry = RetryOptions::keyed(key);
        Promise::spawn(async move { model.admit(command, retry, access).await })
    }

    async fn admit_on(&self, model: &Rc<ContinuationAdmissionModel>) -> Result<ContinuationReceipt> {
        let admitted = self.admitting(model, "intent").await?;
        Ok(admitted.result().expect("a resolved admission").clone())
    }

    async fn admit(&self) -> ContinuationReceipt {
        self.admit_on(&self.model).await.unwrap()
    }

    async fn inspect(&self, receipt: &ContinuationReceipt) -> ContinuationReceipt {
        let id = &receipt.continuation_id;
        self.model.inspect(id, self.access.clone()).await.unwrap()
    }

    async fn reconcile(&self, receipt: &ContinuationReceipt) -> Result<ContinuationReceipt> {
        self.reconcile_on(&self.model, receipt).await
    }

    async fn reconcile_on(
        &self,
        model: &Rc<ContinuationAdmissionModel>,
        receipt: &ContinuationReceipt,
    ) -> Result<ContinuationReceipt> {
        model.reconcile(&receipt.continuation_id, self.access.clone()).await
    }

    fn become_with(&self, permissions: &[Permission]) {
        self.principal.borrow_mut().permissions = permissions.iter().copied().collect();
    }

    async fn status(&self) -> RunStatus {
        self.orc.get_state(&self.run).await.unwrap().run.status
    }

    /// The gate's answer, if it has one.
    async fn answer(&self) -> Option<String> {
        let state = self.orc.get_state(&self.run).await.unwrap();
        let decision = self.command.decision.as_ref().unwrap();
        state.human_inputs[&decision.request_id].answer.clone()
    }

    async fn lease(&self) -> Option<Lease> {
        let resource = run_lease_resource(&self.run);
        self.stores.leases.leases.get(&resource).await.unwrap()
    }

    /// Another interpreter takes the run.
    async fn occupied(&self) -> Lease {
        let request = LeaseRequest {
            resource: run_lease_resource(&self.run),
            holder: "other-interpreter".to_owned(),
            ..LeaseRequest::default()
        };
        self.stores.stores.leases.acquire(request).await.unwrap()
    }

    async fn markers(&self) -> Vec<Json> {
        markers(&self.stores.stores, &self.run, 10).await
    }

    /// The next acquisition of a lease waits: `(it is waiting, let it go on)`.
    fn hold_acquisition(&self) -> (Latch, Latch) {
        let (waiting, release) = (Latch::new(), Latch::new());
        let (reached, go) = (waiting.clone(), release.clone());
        self.stores.leases.acquire.once(move |_, acquire| {
            let (reached, go) = (reached.clone(), go.clone());
            async move {
                reached.release();
                go.wait().await;
                acquire.await
            }
        });
        (waiting, release)
    }

    /// An execution that ended well is told to its caller only later: `(it ended, let it be told)`.
    fn hold_settlement(&self) -> (Latch, Latch) {
        let (settling, release) = (Latch::new(), Latch::new());
        let (reached, go) = (settling.clone(), release.clone());
        self.wrapper.after.always(move |_, ended| {
            let (reached, go) = (reached.clone(), go.clone());
            async move {
                let state = ended.await?;
                reached.release();
                go.wait().await;
                Ok(state)
            }
        });
        (settling, release)
    }
}

fn settled(receipt: &ContinuationReceipt) -> ContinuationReceipt {
    ContinuationReceipt {
        state: ContinuationState::Settled,
        ..receipt.clone()
    }
}

/// `blocked` for `reason`.
#[track_caller]
fn assert_blocked(receipt: &ContinuationReceipt, reason: ContinuationBlock) {
    assert_eq!(receipt.state, ContinuationState::Blocked);
    assert_eq!(receipt.blocked_reason, Some(reason));
}

#[test]
fn revalidates_a_fresh_boundary_after_waiting_for_run_ownership_without_reserving_stale_intent() {
    local(async {
        let f = fixture().await;
        let (waiting, release) = f.hold_acquisition();
        let admission = f.admitting(&f.model, "intent");
        waiting.wait().await;
        // The lookup miss has released its catalog mutex and published no operation.
        assert!(entries(&f.dir.join("admission-retries")).is_empty());
        f.orc.cancel(&f.run, None, None, None).await.unwrap();
        assert_eq!(f.status().await, RunStatus::Cancelled);
        let before = IntentFiles::of(&f.dir);
        release.release();
        assert_eq!(code(admission.await), "CONTINUATION_STALE");
        before.assert_kept(&f.dir);
        assert_eq!(f.work.count(), 0);
        assert_eq!(f.wrapper.after.count(), 0);
    });
}

#[test]
fn preserves_the_semantics_of_a_key_when_another_caller_accepts_and_attaches_before_fresh_ownership_acquisition() {
    local(async {
        for key in ["intent", "other-intent"] {
            let f = fixture().await;
            let winner = f.boot();
            let (waiting, release) = f.hold_acquisition();
            let request = f.admitting(&f.model, key);
            waiting.wait().await;
            let receipt = f.admit_on(&winner).await.unwrap();
            f.reconcile_on(&winner, &receipt).await.unwrap();
            f.work.entered.wait().await;
            let before = IntentFiles::of(&f.dir);
            release.release();
            let observed = request.await;
            if key == "intent" {
                assert_includes(
                    &observed.unwrap(),
                    json!({ "state": "resolved", "replayed": true, "result": receipt }),
                );
            } else {
                assert_eq!(code(observed), "RUN_LEASED");
            }
            before.assert_kept(&f.dir);
            assert_eq!(f.work.count(), 1);
            f.work.finish.release();
            winner.drain().await;
            f.model.drain().await;
        }
    });
}

#[test]
fn rejects_fresh_terminal_intent_without_durable_reservation_publication_attachment_or_execution() {
    local(async {
        for retry in [RetryOptions::keyed("fresh-terminal"), RetryOptions::default()] {
            let f = fixture().await;
            let original = f.admit().await;
            f.reconcile(&original).await.unwrap();
            f.work.entered.wait().await;
            f.work.finish.release();
            f.model.drain().await;
            assert_eq!(f.status().await, RunStatus::Completed);
            assert_eq!(f.inspect(&original).await, settled(&original));
            let before = IntentFiles::of(&f.dir);
            let operations = reservations(&f.dir).await;
            assert_eq!(operations.len(), 1);
            let state = f.orc.get_state(&f.run).await.unwrap();
            let resumes = f.wrapper.after.count();
            for model in [f.model.clone(), f.boot()] {
                let refused = model.admit(f.command.clone(), retry.clone(), f.access.clone()).await;
                assert_eq!(code(refused), "CONTINUATION_STALE");
                assert_eq!(reservations(&f.dir).await, operations);
                before.assert_kept(&f.dir);
                assert_eq!(f.orc.get_state(&f.run).await.unwrap(), state);
                assert_eq!(f.lease().await, None);
                assert_eq!(model.task_count(), 0);
            }
            assert_eq!(f.work.count(), 1);
            assert_eq!(f.wrapper.after.count(), resumes);
            // A retained successful intent still returns its original acceptance on a completed run.
            assert_eq!(f.admit_on(&f.boot()).await.unwrap(), original);
            before.assert_kept(&f.dir);
        }
    });
}

#[test]
fn commits_one_sealed_answer_and_acceptance_and_restart_or_retry_returns_the_original_identity() {
    local(async {
        let f = fixture().await;
        let token = f.boot().expected_boundary(&f.run, f.access.clone()).await.unwrap();
        assert_eq!(token.as_ref(), Some(&f.token));
        let receipt = f.admit().await;
        assert_eq!(receipt.state, ContinuationState::Accepted);
        assert_eq!(f.work.count(), 0);
        assert_eq!(f.admit_on(&f.boot()).await.unwrap(), receipt);
        let public = f.orc.log(&f.run).await;
        assert_eq!(of_type(&public, "continuation.recorded").len(), 1);
        assert!(!orrery_js::json::stringify(&public).contains(NOTE));
        let sealed = sealed_markers(&f.stores.stores, &f.run).await;
        assert_includes(
            &sealed[0]["payload"],
            json!({ "entry": { "schemaVersion": 1, "dispatch": "needed" }, "decision": { "answer": "go" } }),
        );
        assert_eq!(f.inspect(&receipt).await, receipt);
    });
}

#[test]
fn acknowledges_fenced_attachment_before_executor_settlement_and_retains_resume_authority_for_its_lifetime() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        assert_eq!(f.reconcile(&receipt).await.unwrap().state, ContinuationState::Accepted);
        f.work.entered.wait().await;
        assert_eq!(*f.work.effects.borrow(), [true]);
        assert_eq!(f.wrapper.held.get(), 1);
        assert!(f.lease().await.is_some());
        assert_eq!(code(f.reconcile(&receipt).await), "RUN_LEASED");
        assert_eq!(f.work.count(), 1);
        f.work.finish.release();
        f.model.drain().await;
        assert_eq!(f.wrapper.held.get(), 0);
        assert_eq!(f.inspect(&receipt).await.state, ContinuationState::Settled);
        f.reconcile(&receipt).await.unwrap();
        assert_eq!(f.work.count(), 1);
        assert_eq!(decided(&sealed_markers(&f.stores.stores, &f.run).await), 1);
    });
}

#[test]
fn refuses_stale_tokens_and_exact_input_or_option_mismatches_without_answering_or_consuming_the_key() {
    local(async {
        let f = fixture().await;
        let retry = RetryOptions::keyed("invalid-then-corrected");
        let decided = |request_id: &str, option_id: &str| ContinuationCommand {
            decision: Some(ContinuationDecision {
                request_id: request_id.to_owned(),
                option_id: option_id.to_owned(),
                note: None,
            }),
            ..f.command.clone()
        };
        let forged = ContinuationCommand {
            expected_boundary: "forged".to_owned(),
            ..f.command.clone()
        };
        let undecided = ContinuationCommand {
            decision: None,
            ..f.command.clone()
        };
        let request_id = &f.command.decision.as_ref().unwrap().request_id;
        for command in [forged, decided("other", "go"), decided(request_id, "other"), undecided] {
            let refused = f.model.admit(command, retry.clone(), f.access.clone()).await;
            assert_eq!(code(refused), "CONTINUATION_STALE");
            assert!(entries(&f.dir.join("admission-retries")).is_empty());
        }
        assert_eq!(f.answer().await, None);
        let admitted = f.model.admit(f.command.clone(), retry, f.access.clone()).await;
        assert_includes(&admitted.unwrap(), json!({ "state": "resolved", "replayed": false }));
        assert_eq!(f.work.count(), 0);
    });
}

#[test]
fn refuses_fresh_intent_with_a_missing_boundary_key_without_provisioning_replacement_authority() {
    local(async {
        const KEY: &str = "continuation-boundary-key-";
        let f = fixture().await;
        let execution = &f.stores.execution;
        execution
            .get_generation
            .always(|id, read| async move { if id.starts_with(KEY) { Ok(None) } else { read.await } });
        execution.put_generation.forget();
        assert_eq!(code(f.admit_on(&f.model).await), "CONTINUATION_STALE");
        let written = execution.put_generation.calls();
        assert!(!written.iter().any(|id| id.starts_with(KEY)), "{written:?}");
        assert!(entries(&f.dir.join("admission-retries")).is_empty());
        assert_eq!(f.answer().await, None);
        execution.get_generation.restore();
        assert_eq!(f.admit().await.state, ContinuationState::Accepted);
        assert_eq!(f.work.count(), 0);
    });
}

#[test]
fn checks_current_grants_and_owner_or_workspace_before_receipt_diagnostics_and_control_does_not_imply_input_answer() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        f.become_with(&[Permission::RunsRead]);
        assert_eq!(f.inspect(&receipt).await.state, ContinuationState::Accepted);
        assert_eq!(code(f.reconcile(&receipt).await), "AUTH_FORBIDDEN");
        f.become_with(&[Permission::RunsControl]);
        assert_eq!(code(f.reconcile(&receipt).await), "AUTH_FORBIDDEN");
        assert_eq!(
            code(f.model.inspect("missing", f.access.clone()).await),
            "AUTH_FORBIDDEN"
        );
        f.become_with(&[Permission::RunsRead]);
        f.principal.borrow_mut().id = "bob".to_owned();
        let inspected = f.model.inspect(&receipt.continuation_id, f.access.clone()).await;
        assert_eq!(code(inspected), "AUTH_FORBIDDEN");
    });
}

fn resume_required(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message).with_details(json!({ "executionResumeRequired": true }))
}

#[test]
fn records_missing_execution_authority_as_blocked_without_executing_or_answering_again() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        f.wrapper.check.once(|_, _| async { Err(resume_required("expired")) });
        let blocked = f.reconcile(&receipt).await.unwrap();
        assert_blocked(&blocked, ContinuationBlock::AuthorityUnavailable);
        assert_eq!(f.work.count(), 0);
        let restarted = f.boot().inspect(&receipt.continuation_id, f.access.clone()).await;
        assert_eq!(restarted.unwrap().state, ContinuationState::Blocked);
    });
}

#[test]
fn recovers_append_before_ack_by_re_syncing_the_same_correlation_never_a_second_answer() {
    local(async {
        let f = fixture().await;
        let events = &f.stores.events;
        events.append_unique.forget();
        events.synchronize.forget();
        events.append_unique.once(|_, append| async move {
            append.await?;
            Err(OrreryError::plain("simulated lost durable acknowledgement"))
        });
        let lost = f.admit_on(&f.model).await.unwrap_err();
        assert!(lost.to_string().contains("simulated lost"), "{lost}");
        let receipt = f.admit_on(&f.boot()).await.unwrap();
        assert_eq!(receipt.state, ContinuationState::Accepted);
        assert_eq!(events.append_unique.count(), 1);
        assert!(events.synchronize.count() > 0);
        assert_eq!(of_type(&f.orc.log(&f.run).await, "continuation.recorded").len(), 1);
    });
}

#[test]
fn authorizes_scoped_read_only_observers_while_rejecting_cross_workspace_and_revoked_receipt_reads() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        let id = &receipt.continuation_id;
        let all = scope("continuation", RunScope::All);
        let principal = principal("observer", None, &[Permission::RunsRead], all);
        let observer = ContinuationAccess {
            current: Rc::new(move || {
                let principal = principal.clone();
                Box::pin(async move { Ok(principal) })
            }),
            ..f.access.clone()
        };
        assert_eq!(f.model.inspect(id, observer.clone()).await.unwrap(), receipt);
        let elsewhere = ContinuationAccess {
            workspace_id: "another".to_owned(),
            ..observer.clone()
        };
        assert_eq!(code(f.model.inspect(id, elsewhere).await), "RUN_STATE");
        assert_eq!(code(f.model.reconcile(id, observer).await), "AUTH_FORBIDDEN");
    });
}

#[test]
fn checks_revocation_inside_the_commit_fence_and_leaves_the_gate_unanswered() {
    local(async {
        let f = fixture().await;
        let principal = f.principal.clone();
        f.stores.execution.add_sensitivity.always(move |_, add| {
            let principal = principal.clone();
            async move {
                add.await?;
                principal.borrow_mut().permissions = [Permission::RunsRead].into_iter().collect();
                Ok(())
            }
        });
        assert_eq!(code(f.admit_on(&f.model).await), "AUTH_FORBIDDEN");
        assert_eq!(f.answer().await, None);
        assert_eq!(markers(&f.stores.stores, &f.run, 1).await, Vec::<Json>::new());
    });
}

#[test]
fn blocks_stale_accepted_work_after_an_unrelated_journal_change_without_executing() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        let paused = RunPaused {
            reason: Some("operator intervention".to_owned()),
        };
        let paused = EventDraft::from(paused).for_run(&f.run);
        f.stores.stores.events.append(paused).await.unwrap();
        let blocked = f.reconcile(&receipt).await.unwrap();
        assert_blocked(&blocked, ContinuationBlock::UnsafeBoundary);
        assert_eq!(f.work.count(), 0);
    });
}

#[test]
fn does_not_dispatch_after_uncertain_attached_publication_and_recovers_as_ambiguous() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        f.stores.events.append_unique.once(|_, append| async move {
            append.await?;
            Err(OrreryError::plain("simulated attached acknowledgement loss"))
        });
        let blocked = f.reconcile(&receipt).await.unwrap();
        assert_blocked(&blocked, ContinuationBlock::UnsafeBoundary);
        f.model.drain().await;
        assert_eq!(f.work.count(), 0);
        let recovered = f.reconcile_on(&f.boot(), &receipt).await.unwrap();
        assert_blocked(&recovered, ContinuationBlock::UnsafeBoundary);
    });
}

#[test]
fn refuses_competing_run_ownership_without_writing_a_receipt_transition_or_dispatching() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        let lease = f.occupied().await;
        assert_eq!(code(f.reconcile(&receipt).await), "RUN_LEASED");
        assert_eq!(f.work.count(), 0);
        assert_eq!(f.markers().await.len(), 1);
        f.stores.stores.leases.release(&lease).await.unwrap();
    });
}

#[test]
fn preserves_accepted_intent_when_a_real_lease_incumbent_releases_before_the_refusal_is_handled() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        let lease = f.occupied().await;
        let (leases, holder) = (f.stores.leases.leases.clone(), f.orc.lease_holder().to_owned());
        f.stores.leases.acquire.once(move |request, acquire| {
            assert_eq!(request.holder, holder);
            let (leases, lease) = (leases.clone(), lease.clone());
            async move {
                // The actual file lease refuses execution.
                let incumbent = acquire.await?;
                assert_eq!(incumbent.holder, "other-interpreter");
                // Publication would now be able to take its fence.
                leases.release(&lease).await?;
                Ok(incumbent)
            }
        });
        assert_eq!(code(f.reconcile(&receipt).await), "RUN_LEASED");
        assert_eq!(f.lease().await, None);
        assert_eq!(f.inspect(&receipt).await, receipt);
        assert_eq!(f.markers().await.len(), 1);
        assert_eq!(f.work.count(), 0);
        f.stores.leases.acquire.restore();
        assert_eq!(f.reconcile(&receipt).await.unwrap(), receipt);
        f.work.entered.wait().await;
        f.work.finish.release();
        f.model.drain().await;
        assert_eq!(f.inspect(&receipt).await, settled(&receipt));
        assert_eq!(f.work.count(), 1);
    });
}

#[test]
fn strictly_validates_sealed_entries_before_returning_receipt_fields() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        f.stores.execution.get_payloads.always(|references, get| async move {
            let mut payloads = get.await?;
            for (payload, (_, _, kind)) in payloads.iter_mut().zip(references) {
                if kind == "continuation.recorded" {
                    payload["entry"] = json!({ "schemaVersion": 1, "receipt": null });
                }
            }
            Ok(payloads)
        });
        let inspected = f.model.inspect(&receipt.continuation_id, f.access.clone()).await;
        assert_eq!(code(inspected), "RUN_STATE");
    });
}

#[test]
fn refuses_oversized_histories_before_fetching_history_pages() {
    local(async {
        let f = fixture().await;
        f.stores.events.range.forget();
        f.stores.events.last.always(|_, _| async { Ok(Some(100_000)) });
        let token = f.model.expected_boundary(&f.run, f.access.clone()).await.unwrap();
        assert_eq!(token, None);
        assert_eq!(f.stores.events.range.count(), 0);
    });
}

#[test]
fn schedules_production_reconciliation_after_durable_admission_without_awaiting_completion() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        assert_eq!(f.work.count(), 0);
        f.dispatch();
        f.work.entered.wait().await;
        assert_eq!(*f.work.effects.borrow(), [true]);
        f.work.finish.release();
        f.model.drain().await;
        assert_eq!(f.inspect(&receipt).await.state, ContinuationState::Settled);
    });
}

#[test]
fn preserves_the_winning_receipt_when_a_scheduled_replay_loses_before_execution_lease_acquisition() {
    local(async {
        for same in [true, false] {
            let f = fixture().await;
            let loser = if same { f.model.clone() } else { f.boot() };
            let (reserved, release) = (Latch::new(), Latch::new());
            // attachContinuation has reserved its running slot when it requests this summary.
            let (reached, go) = (reserved.clone(), release.clone());
            f.stores.events.types.once(move |_, summary| {
                let (reached, go) = (reached.clone(), go.clone());
                async move {
                    reached.release();
                    go.wait().await;
                    summary.await
                }
            });
            let outcomes: Rc<RefCell<Vec<String>>> = Rc::default();
            let seen = outcomes.clone();
            f.wrapper.after.always(move |_, ended| {
                let seen = seen.clone();
                async move {
                    let ended = ended.await;
                    seen.borrow_mut().push(match &ended {
                        Ok(state) => state.run.status.to_string(),
                        Err(error) => error.code().as_str().to_owned(),
                    });
                    ended
                }
            });
            let receipt = f.admit().await;
            assert_eq!(f.admit_on(&loser).await.unwrap(), receipt);
            // Both retained-key responses schedule real reconciliation.
            f.dispatch();
            reserved.wait().await;
            // The winner remains behind the pre-lease barrier.
            until(|| !outcomes.borrow().is_empty()).await;
            let tasks = f.model.task_count() + if same { 0 } else { loser.task_count() };
            until(|| f.model.task_count() + if same { 0 } else { loser.task_count() } <= tasks).await;
            assert_eq!(f.lease().await, None);
            assert_eq!(states(&f.markers().await), ["accepted"]);
            assert_eq!(*outcomes.borrow(), ["RUN_LEASED"]);
            assert_eq!(code(f.reconcile_on(&loser, &receipt).await), "RUN_LEASED");
            assert_eq!(f.inspect(&receipt).await, receipt);
            assert_eq!(f.work.count(), 0);
            release.release();
            f.work.entered.wait().await;
            f.work.finish.release();
            f.model.drain().await;
            loser.drain().await;
            assert_eq!(f.inspect(&receipt).await, settled(&receipt));
            let markers = sealed_markers(&f.stores.stores, &f.run).await;
            for marker in &markers {
                assert_eq!(marker["payload"]["continuationId"], json!(receipt.continuation_id));
            }
            assert_eq!(states(&markers), ["accepted", "accepted", "settled"]);
            assert_eq!(decided(&markers), 1);
            let log = f.orc.log(&f.run).await;
            assert_eq!(of_type(&log, "run.resumed").len(), 1);
            assert_eq!(of_type(&log, "run.completed").len(), 1);
            assert_eq!(*f.work.effects.borrow(), [true]);
            let last = f.stores.stores.events.last_seq(&f.run).await.unwrap();
            assert_eq!(
                code(f.admitting(&f.model, "fresh-terminal").await),
                "CONTINUATION_STALE"
            );
            assert_eq!(f.stores.stores.events.last_seq(&f.run).await.unwrap(), last);
        }
    });
}

#[test]
fn separate_interpreters_contend_on_the_real_execution_lease_without_changing_the_winning_receipt() {
    local(async {
        let f = fixture().await;
        let stores = Watched::over(file_stores(&directory(&f.dir), None, None).unwrap());
        let other = orchestrator(&stores.stores, WORKFLOW, f.orc.engine.executors.clone());
        other.engine.generations.set(f.orc.engine.generations.get());
        let loser = f.booting().with(other.clone());
        let (reserved, release) = (Latch::new(), Latch::new());
        let (reached, go) = (reserved.clone(), release.clone());
        stores.events.types.once(move |_, summary| {
            let (reached, go) = (reached.clone(), go.clone());
            async move {
                let paused = summary.await;
                reached.release();
                go.wait().await;
                paused
            }
        });
        let receipt = f.admit().await;
        stores.leases.acquire.forget();
        let replay = {
            let (loser, id, access) = (loser.clone(), receipt.continuation_id.clone(), f.access.clone());
            Promise::spawn(async move { loser.reconcile(&id, access).await })
        };
        // The separate interpreter has read dispatch=needed and a paused summary.
        reserved.wait().await;
        f.reconcile(&receipt).await.unwrap();
        f.work.entered.wait().await;
        release.release();
        assert_eq!(code(replay.await), "RUN_LEASED");
        let asked = stores.leases.acquire.calls();
        assert!(asked.iter().any(|request| request.holder == other.lease_holder()));
        assert_eq!(f.inspect(&receipt).await, receipt);
        assert_eq!(f.markers().await.len(), 2);
        f.work.finish.release();
        f.model.drain().await;
        loser.drain().await;
        assert_eq!(f.reconcile_on(&loser, &receipt).await.unwrap(), settled(&receipt));
        assert_eq!(f.work.count(), 1);
    });
}

#[test]
fn startup_discovery_blocks_missing_credentials_then_recovers_the_same_intent_with_original_current_authority() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        let restarted = f.boot();
        restarted.recover_batch(async |_| Ok(None)).await.unwrap();
        let id = &receipt.continuation_id;
        let blocked = restarted.inspect(id, f.access.clone()).await.unwrap();
        assert_blocked(&blocked, ContinuationBlock::AuthorityUnavailable);
        assert_eq!(f.work.count(), 0);
        let original = async |entry: ContinuationEntry| {
            assert_eq!(entry.actor, Some(actor("alice", "credential")));
            Ok(Some(f.access.clone()))
        };
        restarted.recover_batch(original).await.unwrap();
        f.work.entered.wait().await;
        assert_eq!(f.work.count(), 1);
        f.work.finish.release();
        restarted.drain().await;
        let ended = restarted.inspect(id, f.access.clone()).await.unwrap();
        assert_eq!(ended.state, ContinuationState::Settled);
    });
}

#[test]
fn startup_cannot_substitute_the_process_owner_or_a_different_credential() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        let substitute = Principal {
            credential_id: Some("substitute".to_owned()),
            ..f.principal.borrow().clone()
        };
        let access = ContinuationAccess {
            current: Rc::new(move || {
                let substitute = substitute.clone();
                Box::pin(async move { Ok(substitute) })
            }),
            ..f.access.clone()
        };
        f.boot()
            .recover_batch(async |_| Ok(Some(access.clone())))
            .await
            .unwrap();
        assert_blocked(&f.inspect(&receipt).await, ContinuationBlock::AuthorityUnavailable);
        assert_eq!(f.work.count(), 0);
    });
}

#[test]
fn rebuilds_a_missing_locator_only_from_its_verified_authoritative_marker() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        let id = &receipt.continuation_id;
        let locator = format!("private-execution/continuation-locator-{id}.generation.json");
        std::fs::remove_file(f.dir.join(&locator)).unwrap();
        assert_eq!(code(f.boot().inspect(id, f.access.clone()).await), "RUN_STATE");
        let restarted = f.boot();
        restarted.recover_batch(async |_| Ok(None)).await.unwrap();
        let rebuilt = restarted.inspect(id, f.access.clone()).await.unwrap();
        assert_eq!(rebuilt.continuation_id, receipt.continuation_id);
        assert_eq!(rebuilt.operation_id, receipt.operation_id);
        assert_blocked(&rebuilt, ContinuationBlock::AuthorityUnavailable);
        assert_eq!(decided(&markers(&f.stores.stores, &f.run, 100).await), 1);
        assert_eq!(f.work.count(), 0);
    });
}

#[test]
fn default_scheduling_dispatches_without_an_explicit_reconcile_request() {
    local(async {
        let f = fixture().await;
        let boot = Boot {
            scheduled: None,
            ..f.booting()
        };
        let model = boot.with(f.orc.clone());
        let receipt = f.admit_on(&model).await.unwrap();
        assert_eq!(receipt.state, ContinuationState::Accepted);
        assert_eq!(f.work.count(), 0);
        f.work.entered.wait().await;
        assert_eq!(*f.work.effects.borrow(), [true]);
        f.work.finish.release();
        model.drain().await;
        let ended = model.inspect(&receipt.continuation_id, f.access.clone()).await.unwrap();
        assert_eq!(ended.state, ContinuationState::Settled);
    });
}

#[test]
fn does_not_turn_a_lease_refusal_into_an_authority_failure_during_original_settlement() {
    local(async {
        for startup in [false, true] {
            let f = fixture().await;
            let (settling, release_settlement) = f.hold_settlement();
            let (refused, release_refusal) = (Latch::new(), Latch::new());
            let (reached, go) = (refused.clone(), release_refusal.clone());
            f.stores.leases.acquire.always(move |request, acquire| {
                let (reached, go) = (reached.clone(), go.clone());
                async move {
                    let lease = acquire.await?;
                    // The model hears of the refusal only once the original has ended.
                    if lease.holder != request.holder {
                        reached.release();
                        go.wait().await;
                    }
                    Ok(lease)
                }
            });
            let receipt = f.admit().await;
            f.dispatch();
            f.work.entered.wait().await;
            let before = f.model.task_count();
            let recovery = if startup {
                let (model, access) = (f.model.clone(), f.access.clone());
                Some(Promise::spawn(async move {
                    model.recover_batch(async |_| Ok(Some(access.clone()))).await
                }))
            } else {
                assert_eq!(f.admit().await, receipt);
                f.dispatch();
                assert!(f.model.task_count() > before);
                None
            };
            refused.wait().await;
            f.work.finish.release();
            settling.wait().await;
            assert_eq!(f.status().await, RunStatus::Completed);
            assert_eq!(f.lease().await, None);
            release_refusal.release();
            match recovery {
                Some(recovery) => recovery.await.unwrap(),
                None => until(|| f.model.task_count() <= before).await,
            }
            assert_eq!(f.inspect(&receipt).await.state, ContinuationState::Accepted);
            release_settlement.release();
            f.model.drain().await;
            assert_eq!(f.inspect(&receipt).await.state, ContinuationState::Settled);
            assert_eq!(f.work.count(), 1);
        }
    });
}

#[test]
fn classifies_scheduled_failures_without_inventing_authority_loss() {
    local(async {
        // An unknown journal failure, a refusal of the current authority, and one of the current
        // execution authority.
        let journal = OrreryError::new(ErrorCode::RunState, "uncertain journal");
        let cases = [
            (journal, false),
            (auth_forbidden(), true),
            (resume_required("resume unavailable"), true),
        ];
        for (error, blocked) in cases {
            let f = fixture().await;
            let receipt = f.admit().await;
            // The first thing a reconciliation asks is who it is for, and that is what it fails with.
            f.current.once(move |_, _| {
                let error = error.clone();
                async move { Err(error) }
            });
            f.dispatch();
            f.model.drain().await;
            let now = f.inspect(&receipt).await;
            if blocked {
                assert_blocked(&now, ContinuationBlock::AuthorityUnavailable);
            } else {
                assert_eq!(now, receipt);
            }
            assert_eq!(f.work.count(), 0);
        }
    });
}

#[test]
fn preserves_completed_settlement_when_a_replay_read_needed_before_attachment() {
    local(async {
        for same in [true, false] {
            let f = fixture().await;
            let loser = if same { f.model.clone() } else { f.boot() };
            let (preflight, release_preflight) = (Latch::new(), Latch::new());
            let (reached, go) = (preflight.clone(), release_preflight.clone());
            f.wrapper.check.once(move |_, _| {
                let (reached, go) = (reached.clone(), go.clone());
                async move {
                    reached.release();
                    go.wait().await;
                    Ok(())
                }
            });
            let (settling, release_settlement) = f.hold_settlement();
            let receipt = f.admit().await;
            let replay = {
                let (loser, id, access) = (loser.clone(), receipt.continuation_id.clone(), f.access.clone());
                Promise::spawn(async move { loser.reconcile(&id, access).await })
            };
            // Loser has read dispatch=needed and the paused boundary.
            preflight.wait().await;
            f.reconcile(&receipt).await.unwrap();
            f.work.entered.wait().await;
            f.work.finish.release();
            settling.wait().await;
            assert_eq!(f.status().await, RunStatus::Completed);
            assert_eq!(f.lease().await, None);
            // Its stale attachment now enters inner recovery.
            release_preflight.release();
            assert_eq!(replay.await.unwrap().state, ContinuationState::Settled);
            release_settlement.release();
            f.model.drain().await;
            loser.drain().await;
            assert_eq!(f.inspect(&receipt).await.state, ContinuationState::Settled);
            let markers = sealed_markers(&f.stores.stores, &f.run).await;
            assert_eq!(states(&markers), ["accepted", "accepted", "settled"]);
            assert_eq!(decided(&markers), 1);
            assert_eq!(of_type(&f.orc.log(&f.run).await, "run.completed").len(), 1);
            assert_eq!(f.work.count(), 1);
        }
    });
}

#[test]
fn does_not_classify_successful_execution_as_unsafe_after_settlement_refusal() {
    local(async {
        for failure in ["fence", "store", "store-after-append"] {
            let f = fixture().await;
            let receipt = f.admit().await;
            f.reconcile(&receipt).await.unwrap();
            f.work.entered.wait().await;
            let refused = Rc::new(Cell::new(0));
            let count = refused.clone();
            if failure == "fence" {
                f.stores.leases.acquire.once(move |_, _| {
                    count.set(count.get() + 1);
                    async { Err(OrreryError::new(ErrorCode::RunLeased, "settlement fence refused")) }
                });
            } else {
                f.stores.events.append_unique.once(move |_, append| {
                    count.set(count.get() + 1);
                    async move {
                        if failure == "store-after-append" {
                            append.await?;
                        }
                        Err(OrreryError::new(
                            ErrorCode::RunState,
                            "settlement publication uncertain",
                        ))
                    }
                });
            }
            f.work.finish.release();
            f.model.drain().await;
            assert_eq!(refused.get(), 1);
            assert_eq!(f.status().await, RunStatus::Completed);
            let expected = match failure {
                "store-after-append" => ContinuationState::Settled,
                _ => ContinuationState::Accepted,
            };
            assert_eq!(f.inspect(&receipt).await.state, expected);
            let recovered = f.reconcile_on(&f.boot(), &receipt).await.unwrap();
            assert_eq!(recovered.state, ContinuationState::Settled);
            assert_eq!(f.work.count(), 1);
            assert_eq!(states(&f.markers().await), ["accepted", "accepted", "settled"]);
        }
    });
}

#[test]
fn an_attached_continuation_that_loses_its_authority_is_ambiguous_and_never_taken_up_again() {
    local(async {
        let f = fixture().await;
        let receipt = f.admit().await;
        f.reconcile(&receipt).await.unwrap();
        f.work.entered.wait().await;
        // It ran, but nothing says how it ended: its settlement could not take the run's lease.
        f.stores
            .leases
            .acquire
            .once(|_, _| async { Err(OrreryError::new(ErrorCode::RunLeased, "settlement fence refused")) });
        f.work.finish.release();
        f.model.drain().await;
        let dispatches = async || -> Vec<Json> {
            let markers = sealed_markers(&f.stores.stores, &f.run).await;
            let entries = markers.iter().map(|marker| &marker["payload"]["entry"]);
            entries.map(|entry| entry["dispatch"].clone()).collect()
        };
        assert_eq!(dispatches().await, ["needed", "attached"]);
        let restarted = f.boot();
        restarted.recover_batch(async |_| Ok(None)).await.unwrap();
        assert_blocked(&f.inspect(&receipt).await, ContinuationBlock::AuthorityUnavailable);
        assert_eq!(dispatches().await, ["needed", "attached", "ambiguous"]);
        // The original caller comes back, and still nobody may say that it settled.
        let access = f.access.clone();
        let original = async |_: ContinuationEntry| Ok(Some(access.clone()));
        restarted.recover_batch(original).await.unwrap();
        let again = f.reconcile_on(&restarted, &receipt).await.unwrap();
        assert_blocked(&again, ContinuationBlock::AuthorityUnavailable);
        restarted.drain().await;
        assert_eq!(dispatches().await.len(), 3);
        assert_eq!(f.work.count(), 1);
    });
}

#[test]
fn withholds_the_boundary_from_a_caller_that_lost_the_run_while_it_was_read() {
    local(async {
        let f = fixture().await;
        let principal = f.principal.clone();
        f.stores.events.range.always(move |_, read| {
            let principal = principal.clone();
            async move {
                let read = read.await?;
                principal.borrow_mut().permissions.clear();
                Ok(read)
            }
        });
        let boundary = f.model.expected_boundary(&f.run, f.access.clone()).await;
        assert_eq!(code(boundary), "AUTH_FORBIDDEN");
        assert!(f.stores.events.range.count() > 0);
        f.stores.events.range.restore();
        f.become_with(&[Permission::RunsRead]);
        let boundary = f.model.expected_boundary(&f.run, f.access.clone()).await;
        assert_eq!(boundary.unwrap(), Some(f.token.clone()));
    });
}

#[test]
fn uses_terminal_history_when_the_execution_wrapper_rejects_after_completion() {
    local(async {
        let f = fixture().await;
        f.wrapper.after.always(|_, ended| async move {
            ended.await?;
            let message = "wrapper cleanup refused after completion";
            Err(OrreryError::new(ErrorCode::RunState, message))
        });
        let receipt = f.admit().await;
        f.reconcile(&receipt).await.unwrap();
        f.work.entered.wait().await;
        f.work.finish.release();
        f.model.drain().await;
        assert_eq!(f.status().await, RunStatus::Completed);
        assert_eq!(f.inspect(&receipt).await.state, ContinuationState::Settled);
        assert_eq!(f.work.count(), 1);
    });
}

#[test]
fn holds_runtime_activity_from_queued_continuation_admission_through_detached_settlement() {
    local(async {
        use RuntimeActivityReason::{Continuation, Execution};
        let activity = RuntimeActivity::new();
        let f = fixture_with(Some(activity.clone())).await;
        let orc = f.orc.clone();
        let sources = move || {
            Ok(ActivitySnapshot {
                available: true,
                active: if orc.engine.attached_execution_count() > 0 {
                    vec![Execution]
                } else {
                    vec![]
                },
            })
        };
        activity.bind(sources, || false).unwrap();
        let receipt = f.admit().await;
        assert_eq!(receipt.state, ContinuationState::Accepted);
        let fence = activity.prepare("owner", None).unwrap();
        assert_eq!((fence.held, fence.active), (false, vec![Continuation]));
        f.dispatch();
        f.work.entered.wait().await;
        assert!(!activity.prepare("owner", None).unwrap().held);
        let active = activity.snapshot().active;
        assert!(
            active.contains(&Continuation) && active.contains(&Execution),
            "{active:?}"
        );
        f.work.finish.release();
        f.model.drain().await;
        let fence = activity.prepare("owner", None).unwrap();
        assert_eq!((fence.held, fence.active), (true, vec![]));
        let closed = activity.enter(Continuation, false).err().unwrap();
        assert!(closed.to_string().contains("closed"), "{closed}");
        activity.resume("owner").unwrap();
    });
}
