//! From packages/daemon/test/feedback-trigger-recovery.test.ts.

use orrery_base::json;
use orrery_model::submission::GitRefAllowance;
use orrery_model::{
    ErrorInfo, FeedbackDispatchIntentReceipt, OrreryEventPayload, RunCancelled, RunCompleted, RunFailed, RunOutcome,
    RunPaused, RunResumed, StepScheduled, StepStarted, StepWaiting,
};
use orrery_protocol::errors::{ProtocolFault, ProtocolOnlyErrorCode};
use orrery_store::LeaseRequest;
use orrery_testkit::local;

use super::testing::Runs;
use super::*;
use crate::dispatcher::FeedbackAdmissionRefusal;
use crate::testing::intake::SHA_A;
use crate::testing::lanes::SECOND;
use crate::trigger_admission::testing::{FakeAdmissions, accepted, authorities, resolved};
use crate::trigger_principal::testing::Enrolled;

struct Scene {
    enrolled: Enrolled,
    admissions: Rc<FakeAdmissions>,
    runs: Runs,
    recovery: TriggerRecovery,
}

async fn setup() -> Scene {
    let enrolled = Enrolled::new().await;
    let admissions = Rc::new(FakeAdmissions::default());
    let runs = Runs::new();
    Scene {
        recovery: TriggerRecovery {
            authorities: authorities(&enrolled),
            admissions: admissions.clone(),
            orchestrator: runs.orchestrator.clone(),
            new_admission: Rc::new(|| Ok(())),
            clock: Rc::new(runs.clock.clone()),
        },
        enrolled,
        admissions,
        runs,
    }
}

/// The intent whose admission was accepted as `run_id`.
fn intent_of(run_id: &str) -> FeedbackDispatchIntent {
    FeedbackDispatchIntent {
        receipt: Some(FeedbackDispatchIntentReceipt {
            admission_id: Some("adm_1".to_owned()),
            run_id: Some(run_id.to_owned()),
            ..FeedbackDispatchIntentReceipt::new("op_1".to_owned())
        }),
        ..crate::trigger_admission::testing::intent()
    }
}

fn intent() -> FeedbackDispatchIntent {
    intent_of("run_1")
}

fn run_1() -> FeedbackAdmissionAnswer {
    FeedbackAdmissionAnswer::Accepted {
        operation_id: "op_1".to_owned(),
        admission_id: "adm_1".to_owned(),
        run_id: "run_1".to_owned(),
    }
}

impl Scene {
    async fn inspect(&self) -> Option<FeedbackAdmissionAnswer> {
        let binding = &self.enrolled.binding;
        self.recovery.inspect(binding, &intent()).await.unwrap()
    }

    async fn fence(&self, binding: &FeedbackBinding) -> Option<FeedbackAdmissionAnswer> {
        self.recovery.fence(binding, &intent()).await.unwrap()
    }

    async fn run_state(&self, run_id: &str) -> FeedbackRunState {
        let intent = intent_of(run_id);
        self.recovery.run_state(&self.enrolled.binding, &intent).await
    }
}

fn is_auth_invalid(answer: Result<()>) -> bool {
    let error = answer.expect_err("a refusal");
    ProtocolFault::of(&error).is_some_and(|fault| fault.code == ProtocolOnlyErrorCode::AuthInvalid)
}

mod inspect {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn answers_none_when_nothing_is_claimed_under_the_key_and_never_reconciles_then() {
        local(async {
            let t = setup().await;
            assert_eq!(t.inspect().await, None);
            assert!(t.admissions.reconciled.borrow().is_empty());
            let found = t.admissions.found.borrow();
            let (key, authorities) = &found[0];
            assert_eq!(*key, intent().idempotency_key);
            assert_eq!(authorities.principal_id(), "feedback-trigger.fb-1");
        });
    }

    #[test]
    fn reconciles_the_admission_found_under_the_key_as_the_trigger_principal_with_the_ref_allowed() {
        local(async {
            let mut t = setup().await;
            let prepared = json!({ "state": "prepared", "admissionId": "adm_1" });
            t.admissions.finds_once(prepared.clone());
            assert_eq!(t.inspect().await, Some(run_1()));
            let (operation_id, authorities) = t.admissions.reconciled.borrow()[0].clone();
            assert_eq!(operation_id, "op_1");
            let allowance = GitRefAllowance {
                git_ref: "refs/heads/feature/x".to_owned(),
                object: SHA_A.to_owned(),
            };
            let direct = authorities.direct().await.unwrap();
            assert_eq!(direct.git_ref_allowance(), Some(&allowance));
            // It can create the reserved run, so the maintenance fence goes with it.
            assert!(!t.admissions.guarded.get());
            t.recovery.new_admission = Rc::new(|| Err(OrreryError::plain("closed")));
            t.admissions.finds_once(prepared);
            assert_eq!(t.inspect().await, Some(run_1()));
            assert!(t.admissions.guarded.get());
        });
    }

    #[test]
    fn re_reads_the_stored_binding_at_every_check_reconciling_needs_it_enabled_at_the_same_revision() {
        local(async {
            let t = setup().await;
            t.inspect().await;
            let (_, authorities) = t.admissions.found.borrow()[0].clone();
            authorities.check().await.unwrap();
            t.enrolled.disable().await;
            assert!(is_auth_invalid(authorities.check().await));
        });
    }

    #[test]
    fn asks_nothing_once_the_principal_is_revoked() {
        local(async {
            let t = setup().await;
            t.enrolled.revoke().await;
            let revoked = Some(refused(FeedbackAdmissionRefusal::PrincipalRevoked));
            assert_eq!(t.inspect().await, revoked);
            assert_eq!(t.fence(&t.enrolled.binding).await, revoked);
            assert!(t.admissions.found.borrow().is_empty());
            assert!(t.admissions.fenced.borrow().is_empty());
        });
    }
}

mod fence {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn fences_the_key_for_the_bindings_workflow_or_answers_the_admission_that_won() {
        local(async {
            let t = setup().await;
            assert_eq!(t.fence(&t.enrolled.binding).await, None);
            let (key, workflow_id, _) = t.admissions.fenced.borrow()[0].clone();
            assert_eq!(
                (key, workflow_id),
                (intent().idempotency_key, "address-feedback".to_owned())
            );
            t.admissions.fences.borrow_mut().push_back(resolved(accepted()));
            assert_eq!(t.fence(&t.enrolled.binding).await, Some(run_1()));
        });
    }

    #[test]
    fn fences_for_a_disabled_binding_while_the_stored_binding_names_the_grant_and_not_once_it_is_gone() {
        local(async {
            let t = setup().await;
            let disabled = t.enrolled.disable().await;
            t.fence(&disabled).await;
            let (_, _, authorities) = t.admissions.fenced.borrow()[0].clone();
            authorities.check().await.unwrap();
            t.enrolled.bindings.remove("fb-1", 5).await.unwrap();
            assert!(is_auth_invalid(authorities.check().await));
        });
    }
}

mod run_state {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Take `run_1`'s interpreter lease, as another daemon does, for 30 seconds.
    async fn lease(t: &Scene) {
        let request = LeaseRequest {
            resource: run_lease_resource("run_1"),
            holder: "other".to_owned(),
            ttl_ms: Some(30 * SECOND),
            note: None,
        };
        t.runs.stores().leases.acquire(request).await.unwrap();
    }

    #[test]
    fn reads_ended_waiting_and_leased_runs() {
        local(async {
            let t = setup().await;
            let ends: [(&str, OrreryEventPayload); 3] = [
                ("completed", RunCompleted::new(RunOutcome::Success).into()),
                (
                    "failed",
                    RunFailed {
                        error: ErrorInfo::new("INTERNAL".to_owned(), "failed".to_owned()),
                    }
                    .into(),
                ),
                ("cancelled", RunCancelled::default().into()),
            ];
            for (run_id, end) in ends {
                t.runs.started(run_id).await;
                t.runs.record(run_id, end).await;
                assert_eq!(t.run_state(run_id).await, FeedbackRunState::Ended, "{run_id}");
            }
            t.runs.started("run_1").await;
            t.runs.record("run_1", RunPaused { reason: None }).await;
            assert_eq!(t.run_state("run_1").await, FeedbackRunState::Active);
            t.runs.record("run_1", RunResumed {}).await;
            assert_eq!(t.run_state("run_1").await, FeedbackRunState::Interrupted);
            let step = "step_1".to_owned();
            let scheduled = StepScheduled::new(step.clone(), "gate".to_owned(), "gate".to_owned(), 1);
            t.runs.record("run_1", scheduled).await;
            t.runs.record("run_1", StepStarted::new(step.clone())).await;
            lease(&t).await;
            t.runs.clock.advance(SECOND);
            assert_eq!(t.run_state("run_1").await, FeedbackRunState::Active);
            t.runs.clock.advance(60 * SECOND);
            assert_eq!(t.run_state("run_1").await, FeedbackRunState::Interrupted);
            t.runs.record("run_1", StepWaiting::new(step, "hin_1".to_owned())).await;
            assert_eq!(t.run_state("run_1").await, FeedbackRunState::Active);
        });
    }

    #[test]
    fn calls_a_started_run_that_nothing_drives_interrupted() {
        local(async {
            let t = setup().await;
            t.runs.started("run_1").await;
            lease(&t).await;
            t.runs.clock.advance(60 * SECOND);
            assert_eq!(t.run_state("run_1").await, FeedbackRunState::Interrupted);
            let resource = run_lease_resource("run_1");
            t.runs.stores().leases.force_release(&resource).await.unwrap();
            assert_eq!(t.run_state("run_1").await, FeedbackRunState::Interrupted);
            assert!(t.admissions.found.borrow().is_empty());
        });
    }

    #[test]
    fn hands_an_admitted_run_that_never_attached_to_reconciliation_which_drives_it() {
        local(async {
            let t = setup().await;
            t.runs.admitted("run_1").await;
            t.admissions.finds_once(accepted());
            // A run admitted before a disable goes on.
            t.enrolled.disable().await;
            assert_eq!(t.run_state("run_1").await, FeedbackRunState::Active);
            assert_eq!(t.admissions.reconciled.borrow().len(), 1);
            // Nothing is under the key: what became of it is not known.
            assert_eq!(t.run_state("run_1").await, FeedbackRunState::Unknown);
            // While a daemon attaches it, it is left alone.
            lease(&t).await;
            assert_eq!(t.run_state("run_1").await, FeedbackRunState::Active);
            assert_eq!(t.admissions.reconciled.borrow().len(), 1);
        });
    }

    #[test]
    fn is_unknown_when_the_run_cannot_be_read_or_the_receipt_names_none() {
        local(async {
            let t = setup().await;
            assert_eq!(t.run_state("run_1").await, FeedbackRunState::Unknown);
            let binding = &t.enrolled.binding;
            for receipt in [Some(FeedbackDispatchIntentReceipt::new("op_1".to_owned())), None] {
                let intent = FeedbackDispatchIntent { receipt, ..intent() };
                assert_eq!(t.recovery.run_state(binding, &intent).await, FeedbackRunState::Unknown);
            }
        });
    }
}
