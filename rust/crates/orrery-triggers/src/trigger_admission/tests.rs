//! From packages/daemon/test/feedback-trigger-admission.test.ts.

use orrery_model::FeedbackBinding;
use orrery_model::submission::AdmissionFailure;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::testing::{FakeAdmissions, accepted, authorities, intent, resolved};
use super::*;
use crate::dispatcher::FeedbackBoundaryRefusal;
use crate::testing::intake::SHA_A;
use crate::trigger_principal::testing::Enrolled;

struct Scene {
    enrolled: Enrolled,
    admissions: Rc<FakeAdmissions>,
    admission: TriggerAdmission,
    boundary: FeedbackDispatchBoundary,
    refuse: Rc<Cell<bool>>,
    checks: Rc<Cell<usize>>,
}

async fn setup() -> Scene {
    let enrolled = Enrolled::new().await;
    let admissions = Rc::new(FakeAdmissions::default());
    let (refuse, checks) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(0)));
    let (refuses, counts) = (refuse.clone(), checks.clone());
    let check = move || {
        counts.set(counts.get() + 1);
        let refused = refuses.get();
        let checked: orrery_base::LocalBoxFuture<'static, Result<()>> = Box::pin(async move {
            if !refused {
                return Ok(());
            }
            let reason = FeedbackBoundaryRefusal::Fenced.as_str();
            let error = OrreryError::new(ErrorCode::RevisionStale, "refused");
            Err(error.with_details(orrery_base::json!({ "reason": reason })))
        });
        checked
    };
    Scene {
        admission: TriggerAdmission {
            authorities: authorities(&enrolled),
            admissions: admissions.clone(),
        },
        boundary: FeedbackDispatchBoundary {
            binding_id: "fb-1".to_owned(),
            revision: 4,
            check: Rc::new(check),
        },
        enrolled,
        admissions,
        refuse,
        checks,
    }
}

impl Scene {
    async fn admit(&self, binding: &FeedbackBinding, intent: &FeedbackDispatchIntent) -> FeedbackAdmissionAnswer {
        self.admission.admit(binding, intent, &self.boundary).await.unwrap()
    }

    /// The enrolled binding's own intent.
    async fn admit_own(&self) -> FeedbackAdmissionAnswer {
        self.admit(&self.enrolled.binding, &intent()).await
    }

    fn asked(&self) -> usize {
        self.admissions.admitted.borrow().len()
    }

    fn fail(&self, code: ErrorCode) {
        let error = OrreryError::new(code, "refused");
        self.admissions.admits.borrow_mut().push_back(Err(error));
    }

    /// The command and authority of the first admission.
    fn first(&self) -> (DirectAdmissionCommand, Rc<dyn DirectAdmissionAuthority>) {
        let admitted = self.admissions.admitted.borrow();
        (admitted[0].command.clone(), admitted[0].authority.clone())
    }
}

fn run_1() -> FeedbackAdmissionAnswer {
    FeedbackAdmissionAnswer::Accepted {
        operation_id: "op_1".to_owned(),
        admission_id: "adm_1".to_owned(),
        run_id: "run_1".to_owned(),
    }
}

fn pending(operation_id: &str) -> FeedbackAdmissionAnswer {
    FeedbackAdmissionAnswer::Pending {
        operation_id: Some(operation_id.to_owned()),
    }
}

fn is_auth_invalid(answer: Result<()>) -> bool {
    let error = answer.expect_err("a refusal");
    ProtocolFault::of(&error).is_some_and(|fault| fault.code == ProtocolOnlyErrorCode::AuthInvalid)
}

const REFUSED: FeedbackAdmissionRefusal = FeedbackAdmissionRefusal::AdmissionRefused;
const REVOKED: FeedbackAdmissionRefusal = FeedbackAdmissionRefusal::PrincipalRevoked;

fn someone_else() -> FeedbackDispatchIntent {
    FeedbackDispatchIntent {
        principal_id: "someone-else".to_owned(),
        ..intent()
    }
}

#[test]
fn admits_the_intents_exact_command_under_its_key_as_the_trigger_principal_allowing_only_its_ref() {
    local(async {
        let t = setup().await;
        assert_eq!(t.admit_own().await, run_1());
        let (command, authority) = t.first();
        let vars = orrery_base::json!({
            "batchId": intent().batch_id, "repositoryId": 7001, "prNumber": 42,
        });
        let expected = DirectAdmissionCommand {
            workflow_id: "address-feedback".to_owned(),
            expected_workflow_revision: Some("rev-1".to_owned()),
            git_ref: Some("refs/heads/feature/x".to_owned()),
            expected_git_ref_object: Some(SHA_A.to_owned()),
            vars: vars.as_object().cloned(),
            ..DirectAdmissionCommand::default()
        };
        assert_eq!(command, expected);
        let key = t.admissions.admitted.borrow()[0].key.clone();
        assert_eq!(key, Some(intent().idempotency_key));
        assert_eq!(authority.workspace_id(), "ws_1");
        let actor = MutationActor {
            credential_id: Some(t.enrolled.credential_id().to_owned()),
            ..MutationActor::new("feedback-trigger.fb-1".to_owned())
        };
        assert_eq!(*authority.actor(), actor);
        let allowance = GitRefAllowance {
            git_ref: "refs/heads/feature/x".to_owned(),
            object: SHA_A.to_owned(),
        };
        assert_eq!(authority.git_ref_allowance(), Some(&allowance));
        // The principal's own scope still decides: another workflow is not one it may start.
        let other = DirectAdmissionCommand {
            workflow_id: "other".to_owned(),
            ..DirectAdmissionCommand::default()
        };
        let refusal = authority.authorize(&other).await.unwrap_err();
        assert!(refusal.is(ErrorCode::WorkflowNotFound), "{refusal}");
    });
}

#[test]
fn refuses_before_asking_for_another_workspace_repository_or_workflow() {
    local(async {
        let t = setup().await;
        let changes: [fn(&mut FeedbackDispatchIntent); 3] = [
            |intent| intent.lane.workspace_id = "ws_2".to_owned(),
            |intent| intent.lane.repository_id = 7002,
            |intent| intent.command.workflow_id = "other".to_owned(),
        ];
        for change in changes {
            let mut intent = intent();
            change(&mut intent);
            assert_eq!(t.admit(&t.enrolled.binding, &intent).await, refused(REFUSED));
        }
        let elsewhere = FeedbackBinding {
            workspace_id: "ws_2".to_owned(),
            ..t.enrolled.binding.clone()
        };
        assert_eq!(t.admit(&elsewhere, &intent()).await, refused(REFUSED));
        assert_eq!(t.asked(), 0);
    });
}

#[test]
fn asks_nothing_once_the_principals_credential_is_revoked_or_names_another_principal() {
    local(async {
        let t = setup().await;
        assert_eq!(t.admit(&t.enrolled.binding, &someone_else()).await, refused(REVOKED));
        t.enrolled.revoke().await;
        assert_eq!(t.admit_own().await, refused(REVOKED));
        assert_eq!(t.asked(), 0);
    });
}

#[test]
fn maps_each_admission_answer() {
    local(async {
        let t = setup().await;
        let failure = |code| DirectAdmissionResult::RecoverableFailure {
            admission_id: "adm_1".to_owned(),
            run_id: Some("run_1".to_owned()),
            failure: AdmissionFailure::new(code, "refused"),
        };
        let named = |reason, admission_id: &str| FeedbackAdmissionAnswer::Refused {
            reason,
            operation_id: Some("op_1".to_owned()),
            admission_id: Some(admission_id.to_owned()),
        };
        let reconcile = FeedbackAdmissionAnswer::Reconcile {
            operation_id: "op_1".to_owned(),
            admission_id: "adm_1".to_owned(),
            run_id: Some("run_1".to_owned()),
        };
        let fenced = DirectAdmissionResult::Fenced {
            admission_id: "fence_1".to_owned(),
        };
        let prepared = DirectAdmissionResult::Prepared {
            admission_id: "adm_1".to_owned(),
        };
        let answers = [
            (
                failure(ErrorCode::GitRefMoved),
                named(FeedbackAdmissionRefusal::HeadMoved, "adm_1"),
            ),
            (failure(ErrorCode::RunState), reconcile),
            (fenced, named(REFUSED, "fence_1")),
            (prepared, pending("op_1")),
        ];
        for (result, expected) in answers {
            let answer = RetryResult::Resolved {
                operation_id: "op_1".to_owned(),
                replayed: true,
                result,
            };
            t.admissions.admits.borrow_mut().push_back(Ok(answer));
            assert_eq!(t.admit_own().await, expected);
        }
        let unfinished = RetryResult::in_progress("op_1");
        t.admissions.admits.borrow_mut().push_back(Ok(unfinished));
        assert_eq!(t.admit_own().await, pending("op_1"));
    });
}

#[test]
fn treats_an_error_as_final_only_when_nothing_is_claimed_under_the_key_and_the_refusal_is_known() {
    local(async {
        let t = setup().await;
        t.fail(ErrorCode::RetryConflict);
        let conflict = refused(FeedbackAdmissionRefusal::RetryConflict);
        assert_eq!(t.admit_own().await, conflict);
        assert!(t.admissions.found.borrow().is_empty());
        t.fail(ErrorCode::WorkflowInvalid);
        assert_eq!(t.admit_own().await, refused(REFUSED));
        t.fail(ErrorCode::GitRefMoved);
        assert_eq!(t.admit_own().await, refused(FeedbackAdmissionRefusal::HeadMoved));
        t.fail(ErrorCode::StoreWrite);
        assert_eq!(t.admit_own().await, NOT_KNOWN);
        // The credential was revoked during the call.
        t.admissions.admits.borrow_mut().push_back(Err(auth_invalid()));
        assert_eq!(t.admit_own().await, refused(REVOKED));
        // Claimed after all: the claim's own answer.
        t.fail(ErrorCode::WorkflowInvalid);
        t.admissions.finds_once(accepted());
        assert_eq!(t.admit_own().await, run_1());
        // A lookup that cannot answer is not known.
        t.fail(ErrorCode::WorkflowInvalid);
        let unreadable = Err(OrreryError::plain("unreadable"));
        t.admissions.finds.borrow_mut().push_back(unreadable);
        assert_eq!(t.admit_own().await, NOT_KNOWN);
        // The lookup is made as the trigger principal, in the daemon's workspace.
        let found = t.admissions.found.borrow();
        let (key, authorities) = &found[0];
        assert_eq!(*key, intent().idempotency_key);
        assert_eq!(authorities.principal_id(), "feedback-trigger.fb-1");
        assert_eq!(authorities.workspace_id(), "ws_1");
    });
}

#[test]
fn re_reads_the_binding_not_the_one_passed_in_unenrolled_paused_or_changed_admits_nothing() {
    local(async {
        for change in ["remove", "disable", "revise"] {
            let t = setup().await;
            match change {
                "remove" => t.enrolled.remove().await,
                "disable" => drop(t.enrolled.disable().await),
                _ => {
                    let bindings = &t.enrolled.bindings;
                    bindings.update("fb-1", 4, |binding| binding).await.unwrap();
                }
            }
            // The caller still holds the enabled binding at revision 4. Not known rather than
            // refused: the dispatcher's next pass looks the key up and re-gates on the binding as
            // it is.
            assert_eq!(t.admit_own().await, NOT_KNOWN, "{change}");
            assert_eq!(t.asked(), 0, "{change}");
        }
    });
}

#[test]
fn checks_the_dispatchers_boundary_at_the_authorization_step_so_a_change_during_the_call_refuses() {
    local(async {
        let t = setup().await;
        // The lease is lost after the call began, before admission authorizes.
        let refuse = t.refuse.clone();
        t.admissions.admitting.replace(Some(Box::new(move || refuse.set(true))));
        // Nothing claimed and the boundary refused: not known, so the lane stays and is looked up.
        assert_eq!(t.admit_own().await, NOT_KNOWN);
        assert_eq!(t.asked(), 1);
        assert!(t.checks.get() > 0);
    });
}

#[test]
fn a_boundary_that_cannot_be_checked_admits_nothing_and_leaves_the_answer_not_known() {
    local(async {
        let t = setup().await;
        let boundary = FeedbackDispatchBoundary {
            check: Rc::new(|| Box::pin(async { Err(OrreryError::plain("unreadable")) })),
            ..t.boundary.clone()
        };
        let answer = t.admission.admit(&t.enrolled.binding, &intent(), &boundary).await;
        assert_eq!(answer.unwrap(), NOT_KNOWN);
    });
}

#[test]
fn attaches_the_accepted_runs_execution_after_the_lane_moved_on_but_only_while_the_binding_and_grant_hold() {
    local(async {
        let t = setup().await;
        assert_eq!(t.admit_own().await, run_1());
        let (command, authority) = t.first();
        // The dispatcher has recorded the receipt and moved the lane to `running`: its boundary now
        // refuses, and the run admitted inside it is still executed (C10 found it never was).
        t.refuse.set(true);
        let checks = t.checks.get();
        authority.authorize(&command).await.unwrap();
        assert_eq!(t.checks.get(), checks);
        // The exact grant and the binding are still checked at that later step.
        t.enrolled.revoke().await;
        assert!(is_auth_invalid(authority.authorize(&command).await));
        let paused = setup().await;
        assert_eq!(paused.admit_own().await, run_1());
        paused.refuse.set(true);
        paused.enrolled.disable().await;
        let (command, authority) = paused.first();
        assert!(is_auth_invalid(authority.authorize(&command).await));
    });
}

#[test]
fn looks_the_key_up_read_only_for_a_paused_binding_too_and_never_admits() {
    local(async {
        let t = setup().await;
        let lookup = async |intent| t.admission.lookup(&t.enrolled.binding, &intent).await.unwrap();
        assert_eq!(lookup(intent()).await, None);
        t.admissions.finds_once(accepted());
        t.enrolled.disable().await;
        assert_eq!(lookup(intent()).await, Some(run_1()));
        assert_eq!(t.asked(), 0);
        assert_eq!(lookup(someone_else()).await, Some(refused(REVOKED)));
        // Its authority reads, whatever the binding's state, and submits nothing.
        let (_, authorities) = t.admissions.found.borrow()[1].clone();
        authorities.check().await.unwrap();
        let submitted = authorities.request().await.err().unwrap();
        assert_eq!(submitted.message(), "a trigger submits no requests");
    });
}

#[test]
fn a_receipt_that_no_admission_writes_is_an_error() {
    assert!(recorded_answer(resolved(orrery_base::json!({ "state": "other" }))).is_err());
}
