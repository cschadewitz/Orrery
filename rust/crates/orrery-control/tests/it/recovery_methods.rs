//! #357 phase 2, from packages/daemon/test/recovery-methods.test.ts: `runs.recovery` reads the
//! assessment, `runs.reviewEffect` records a review, and `runs.recover` starts a checkpoint attempt
//! through retry-safe admission and drives it, once per key, under the same first-attachment policy as an
//! admitted run. The methods are called as the method table calls them; the table has its own suites.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::method::MethodContext;
use orrery_base::{Json, Result, json};
use orrery_control::admission_retry::AdmissionAuthorities;
use orrery_control::maintenance::{Maintenance, MaintenanceOptions};
use orrery_control::operator_mutations::*;
use orrery_core::util::hash::sha256;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::admission_retry::{RetryOperationKind, RetryRecord};
use orrery_model::{
    Artifact, OrreryEventInput, RecoveryBlocker, RecoveryCheckpoint, RecoveryKind, RecoveryOption, RecoveryReadiness,
    RecoveryUnverified,
};
use orrery_protocol::RunsRecoveryResult;
use orrery_store::{ArtifactStore, EventStore};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::code;
use crate::support::operator::{identity, target};
use crate::support::parked::Parked;
use crate::support::recovery::{Fixture, accepted, fixture, step};

fn attempt_option(options: Vec<RecoveryOption>) -> RecoveryOption {
    let mut options = options.into_iter();
    options
        .find(|option| option.kind == RecoveryKind::CheckpointAttempt)
        .unwrap()
}

#[test]
fn reads_the_assessment_records_a_review_then_starts_one_attempt_per_key_and_drives_it() {
    local(async {
        let f = fixture("owner").await;
        let b = &step(&f.source, "b").id;

        // The failed step may have acted: the checkpoint attempt is blocked until it is reviewed.
        let before = f.assessment().await;
        let uncertain: Vec<&String> = before.uncertain.iter().map(|step| &step.step_run_id).collect();
        assert_eq!(uncertain, [b]);
        let option = attempt_option(before.options);
        assert_eq!(option.readiness, RecoveryReadiness::Blocked);
        assert_eq!(option.blockers, [RecoveryBlocker::EffectUnreviewed]);
        assert_eq!(code(f.recover(f.run_id(), "k1", None).await), "RECOVERY_BLOCKED");

        f.review("run-again", Some("checked: nothing changed")).await.unwrap();
        let source = f.get(f.run_id()).await;
        let reviewed = source.steps.iter().find(|step| step.id == *b).unwrap();
        assert_includes(
            &reviewed.effect_review,
            json!({ "decision": "run-again", "note": "checked: nothing changed" }),
        );
        let after = attempt_option(f.assessment().await.options);
        assert_ne!(after.readiness, RecoveryReadiness::Blocked);

        // The refused key left no claim: the same key now starts the attempt.
        let receipt = accepted(f.recover(f.run_id(), "k1", None).await.unwrap());
        assert_eq!(receipt.source_run_id, f.run_id());
        // An attempt is a new run of the source's workflow, authorized as one.
        assert!(f.caller.workflows_authorized.borrow().contains(&"flow".to_owned()));

        f.completes(&receipt.run_id).await;
        assert_eq!(*f.executed.borrow(), std::slice::from_ref(&receipt.run_id));
        let attempt = f.get(&receipt.run_id).await;
        let checkpoint = to_value(&attempt.run.checkpoint);
        assert!(checkpoint["stepRunId"].is_string());
        assert_eq!(
            checkpoint,
            json!({ "runId": f.run_id(), "stepRunId": checkpoint["stepRunId"] })
        );
        let steps: Vec<_> = attempt
            .steps
            .iter()
            .map(|step| {
                let reused = step.reused_from.as_ref().map(|origin| origin.run_id.as_str());
                (step.node_id.as_str(), reused)
            })
            .collect();
        let source = Some(f.run_id());
        assert_eq!(steps, [("s", source), ("a", source), ("b", None), ("e", None)]);

        // The same key returns the same attempt, and nothing new runs.
        let replay = accepted(f.recover(f.run_id(), "k1", None).await.unwrap());
        assert_eq!(replay, receipt);
        assert_eq!(f.attempts().await, 1);
        assert_eq!(f.executed.borrow().len(), 1);
        // Its receipt reads back through the ordinary admission lookup.
        let inspected = f.admission(&receipt.operation_id).await.unwrap();
        assert_includes(
            &inspected,
            json!({ "state": "resolved", "result": { "state": "accepted", "runId": receipt.run_id } }),
        );
        // A completed attempt has nothing to recover.
        assert_eq!(code(f.recover(&receipt.run_id, "k2", None).await), "RECOVERY_BLOCKED");
    });
}

/// The invocation as it is, and none of the guarded run methods.
struct Unguarded;

#[async_trait(?Send)]
impl OperatorMutationComposition for Unguarded {
    async fn current(&self, invocation: &MethodContext, _: &str) -> Result<MethodContext> {
        Ok(invocation.clone())
    }
    async fn invoke_legacy(&self, _: &str, _: Json, _: MethodContext) -> Result<Json> {
        panic!("not used")
    }
}

/// One of the operator's methods over the fixture's admissions.
async fn operator(f: &Fixture, method: &str, operation_id: &str) -> Result<Json> {
    let caller = f.caller.clone();
    let authorities: OfCaller<Rc<dyn AdmissionAuthorities>> = Rc::new(move |_| {
        let authorities = crate::support::recovery::Authorities::of(&caller);
        Box::pin(async move { Ok(Rc::new(authorities) as Rc<dyn AdmissionAuthorities>) })
    });
    let methods = operator_mutation_methods(Some(OperatorMutationSources {
        composition: Rc::new(Unguarded),
        identity: identity(),
        control: true,
        reads: true,
        requests: None,
        admissions: Some((f.admissions.clone(), authorities)),
        commands: None,
        continuations: None,
        revisions: None,
        maintenance: f.maintenance.clone(),
    }));
    let method = &methods[method];
    let params = json!({ "target": target(), "operationId": operation_id });
    (method.handle)(method.params.parse(&params)?, MethodContext::default()).await
}

#[test]
fn keeps_a_reserved_attempt_uncreated_while_new_admission_is_closed_and_reconciles_it_after() {
    local(async {
        let mut f = fixture("owner").await;
        let open = Rc::new(Cell::new(true));
        let now = open.clone();
        f.maintenance = Some(Maintenance::new(MaintenanceOptions {
            new_admission_open: Some(Rc::new(move || Ok(now.get()))),
            ..MaintenanceOptions::default()
        }));
        // Interrupted between reserving the attempt and creating it.
        let (operation, reserved) = f.interrupted().await;

        // The operator endpoints have no checkpoint receipt: refused before anything can create it.
        for method in ["operator.reconcileAdmission", "operator.admission"] {
            assert_eq!(code(operator(&f, method, &operation).await), "NOT_SUPPORTED");
        }
        assert_eq!(f.last_seq(&reserved).await, None);

        // A drain closes new admission: reconciling would create the run, so it is refused.
        open.set(false);
        assert_eq!(code(f.reconcile(&operation, None).await), "PROTOCOL_MESSAGE");
        assert_eq!(f.last_seq(&reserved).await, None);
        // Reading the receipt stays open, and stays read-only.
        assert_includes(
            &f.admission(&operation).await.unwrap(),
            json!({ "state": "resolved", "result": { "state": "recoverable-failure", "runId": reserved } }),
        );
        assert_eq!(f.last_seq(&reserved).await, None);
        assert_eq!(f.executed.borrow().len(), 0);

        // Admission reopens: the same reconciliation creates exactly the reserved attempt and drives it.
        open.set(true);
        assert_includes(
            &f.reconcile(&operation, None).await.unwrap(),
            json!({ "state": "resolved", "result": { "state": "accepted", "runId": reserved } }),
        );
        f.completes(&reserved).await;
        assert_eq!(f.executed.borrow().len(), 1);
    });
}

#[test]
fn reconciles_only_a_checkpoint_receipt_when_asked_for_one_before_touching_any_other_kind() {
    local(async {
        let f = fixture("owner").await;
        let (operation, reserved) = f.interrupted().await;

        // The same call for a receipt of another kind (here a direct admission's) is refused after
        // reading its kind and before any reconciliation, of either kind, can begin.
        let recover = Some(RetryOperationKind::RunRecover);
        f.claims.read.forget();
        let writes = f.claims.writes.get();
        f.claims.read.once(async |_, read| {
            let mut record: Option<RetryRecord> = read.await?;
            record.as_mut().unwrap().scope.kind = RetryOperationKind::RunAdmit;
            Ok(record)
        });
        assert_eq!(code(f.reconcile(&operation, recover).await), "NOT_SUPPORTED");
        // A reconciliation of either kind reads the claim again before anything else.
        assert_eq!(f.claims.read.count(), 1);
        assert_eq!(f.claims.writes.get(), writes);
        assert_eq!(f.last_seq(&reserved).await, None);

        // The checkpoint receipt itself, named as one, reconciles as before.
        assert_includes(
            &f.reconcile(&operation, recover).await.unwrap(),
            json!({ "state": "resolved", "result": { "state": "accepted", "runId": reserved } }),
        );
        f.completes(&reserved).await;
    });
}

/// An artifact in `run_id`, put straight into the store.
async fn put_artifact(artifacts: &dyn ArtifactStore, id: &str, run_id: &str) {
    let body = "# secret\n";
    let artifact: Artifact = from_value(json!({
        "id": id, "kind": "spec", "name": "spec", "path": format!("/tmp/{id}.md"), "mediaType": "text/markdown",
        "contentHash": sha256(body), "size": body.len(), "version": 1,
        "producedBy": { "runId": run_id, "stepRunId": format!("{run_id}-step"), "agentId": "claude" },
        "parents": [], "data": {}, "createdAt": "1970-01-01T00:00:00.000Z",
    }))
    .unwrap();
    artifacts.put(artifact, body.into()).await.unwrap();
}

async fn append(events: &dyn EventStore, kind: &str, run_id: &str, payload: Json) {
    let event = json!({ "type": kind, "runId": run_id, "payload": payload });
    let event: OrreryEventInput = from_value(event).unwrap();
    events.append(event).await.unwrap();
}

#[test]
fn assesses_without_artifact_reads_or_ids_for_a_run_reader_who_may_not_read_artifacts() {
    local(async {
        let h = Parked::new().await;
        // A completed step of alice's run that produced an artifact.
        let (run_id, events) = (&h.run_id, &*h.stores.stores.events);
        put_artifact(&*h.stores.stores.artifacts, "art_private", run_id).await;
        let scheduled = json!({ "stepRunId": "made-it", "nodeId": "s", "nodeType": "start", "attempt": 1 });
        append(events, "step.scheduled", run_id, scheduled).await;
        let started = json!({ "stepRunId": "made-it", "inputArtifactIds": [] });
        append(events, "step.started", run_id, started).await;
        let completed = json!({ "stepRunId": "made-it", "result": { "artifactIds": ["art_private"], "data": {} } });
        append(events, "step.completed", run_id, completed).await;
        let (get, bytes) = (&h.stores.artifacts.get, &h.stores.artifacts.bytes);
        get.forget();
        bytes.forget();
        let run = json!({ "runId": run_id });
        let made_it = |result: Json| -> RecoveryCheckpoint {
            let assessment = from_value::<RunsRecoveryResult>(result).unwrap().assessment;
            let mut checkpoints = assessment.checkpoints.into_iter();
            checkpoints
                .find(|checkpoint| checkpoint.step_run_id == "made-it")
                .unwrap()
        };

        // alice with runs.read alone: no artifact is opened or named; checkpoints are unverified.
        let narrow = h.rpc(&h.runs_only, "runs.recovery", run.clone()).await.unwrap();
        assert!(!stringify(&narrow).contains("art_private"));
        assert_eq!(get.count(), 0);
        assert_eq!(bytes.count(), 0);
        let checkpoint = made_it(narrow);
        let unchecked = RecoveryUnverified::ArtifactsUnchecked;
        assert!(checkpoint.unverified.contains(&unchecked));
        assert!(!checkpoint.blockers.contains(&RecoveryBlocker::MissingArtifact));

        // alice's own client credential may read artifacts: the same artifact is checked and named.
        let full = h.rpc(&h.alice, "runs.recovery", run.clone()).await.unwrap();
        assert!(bytes.count() > 0);
        let reused = made_it(full);
        assert!(!reused.unverified.contains(&unchecked));
        let mut ids = reused.reused.iter().flat_map(|step| &step.artifact_ids);
        assert!(ids.any(|id| id == "art_private"));
        // Another principal cannot read alice's run at all.
        assert_eq!(code(h.rpc(&h.bob, "runs.recovery", run).await), "RUN_NOT_FOUND");
    });
}
