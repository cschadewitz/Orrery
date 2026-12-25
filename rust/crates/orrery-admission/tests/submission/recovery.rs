//! What an admission does after a crash, a lost record or a forged one. From
//! packages/engine/test/request-submission.test.ts.

use std::rc::Rc;

use orrery_base::{ErrorCode, json};
use orrery_js::json::{stringify, to_value};
use orrery_model::submission::{SubmissionAuthority as _, SubmissionResult, SubmissionService as _};
use orrery_model::{Request, RequestStatus, RunStatus, SUBMISSION_CORRELATION_VAR};
use orrery_plan::{Admission, AdmissionState, AdmissionStore as _};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::ExecutionInputs;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::engine::StartFault;
use crate::faults::When;
use crate::fixture::*;

const FOLLOW_UP: &str = "id: direct-followup
name: Followup
start: s
nodes: { s: { type: start }, e: { type: end } }
edges: [{ from: s, to: e }]";

const SETTLEMENT: &str = "id: settlement-program
name: Settlement
start: s
nodes: { s: { type: start }, e: { type: end, outcome: success } }
edges: [{ from: s, to: e }]";

const FAILING: &str = "id: settlement-program
name: Settlement
start: s
nodes: { s: { type: start }, e: { type: end, outcome: failure } }
edges: [{ from: s, to: e }]";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boundary {
    Request(bool),
    Run(bool),
    Owner,
    Link(bool),
    Accepted(bool),
}

/// Fail once at `boundary`: before the write, or after it when the flag says so.
fn arm(f: &Fixture, boundary: Boundary) {
    let at = |after: bool| if after { When::After } else { When::Before };
    match boundary {
        Boundary::Request(after) => {
            let when = at(after);
            f.requests
                .fail_put(move |request, now| now == when && request.program_run_id.is_none());
        }
        Boundary::Link(after) => {
            let when = at(after);
            f.requests
                .fail_put(move |request, now| now == when && request.program_run_id.is_some());
        }
        Boundary::Accepted(after) => {
            let when = at(after);
            let records = &f.admissions.documents;
            records.fail_put(move |record, now| now == when && record.state == AdmissionState::Accepted);
        }
        Boundary::Run(after) => {
            let fault = if after { StartFault::After } else { StartFault::Before };
            f.engine.fault.set(Some(fault));
        }
        Boundary::Owner => f.authority.fail_next_owner.set(true),
    }
}

#[test]
fn reconciles_every_durable_write_boundary_without_a_second_root() {
    local(async {
        for boundary in [
            Boundary::Request(false),
            Boundary::Request(true),
            Boundary::Run(false),
            Boundary::Run(true),
            Boundary::Owner,
            Boundary::Link(false),
            Boundary::Link(true),
            Boundary::Accepted(false),
            Boundary::Accepted(true),
        ] {
            let f = Fixture::new().await;
            arm(&f, boundary);
            let failed = f.submit(command(json!({}))).await.unwrap();
            assert_incomplete(&failed);
            assert!(!stringify(&failed).contains("secret"), "{failed:?}");
            let existing = f.engine.list_runs().await;
            f.requests.mend();
            f.admissions.documents.mend();
            let restarted = f.another_service();
            let id = failed.admission_id();
            let (a, b) = futures_util::join!(restarted.reconcile(id, f.authority.clone()), f.reconcile(id));
            let a = a.unwrap();
            assert_eq!(a, b.unwrap(), "{boundary:?}");
            assert_eq!((a.admission_id(), a.request_id()), (id, failed.request_id()));
            if boundary == Boundary::Run(true) {
                assert_incomplete(&a);
                assert_eq!(f.engine.list_runs().await, existing);
                assert_eq!(existing.len(), 1);
                continue;
            }
            let (.., run_id) = accepted(&a);
            assert_eq!(f.engine.list_runs().await, std::slice::from_ref(&run_id));
            assert!(existing.is_empty() || existing == std::slice::from_ref(&run_id));
            assert!(f.authority.owner(&run_id).await.is_some());
        }
    });
}

#[test]
fn keeps_prepared_discoverable_when_both_request_and_failure_marker_writes_fail() {
    local(async {
        let f = Fixture::new().await;
        f.requests.fail_put(|_, when| when == When::Before);
        let records = &f.admissions.documents;
        records.fail_put(|record, when| when == When::Before && record.state != AdmissionState::Prepared);
        let failed = f.submit(command(json!({}))).await.unwrap();
        let prepared = SubmissionResult::Prepared {
            admission_id: failed.admission_id().to_owned(),
            request_id: failed.request_id().to_owned(),
        };
        assert_eq!(f.service.list(f.authority.clone()).await.unwrap(), [prepared]);
    });
}

#[test]
fn fails_closed_if_a_restart_cannot_restore_the_original_generation() {
    local(async {
        let f = Fixture::new().await;
        f.engine.fault.set(Some(StartFault::Before));
        let result = f.submit(command(json!({}))).await.unwrap();
        // Never silently uses current choices.
        f.launches.generation.replace("fixture-generation-2".to_owned());
        assert_incomplete(&f.reconcile(result.admission_id()).await.unwrap());
        assert_eq!(f.engine.list_runs().await, Vec::<String>::new());
    });
}

#[test]
fn rechecks_revocation_before_creation_and_ownership_preserving_discoverable_recovery() {
    local(async {
        let f = Fixture::new().await;
        let authority = f.authority.clone();
        let revoke = move || authority.refuse("revoked");
        f.launches.before_start.replace(Some(Rc::new(revoke)));
        let result = f.submit(command(json!({}))).await.unwrap();
        assert_incomplete(&result);
        assert_eq!(f.authority.admitted.get(), 0);
        let error = f.reconcile(result.admission_id()).await.unwrap_err();
        assert_eq!(error.message(), "revoked");
    });
}

#[test]
fn recovers_from_actual_file_stores_after_restart_retaining_ciphertext_and_original_run() {
    local(async {
        let folder = Folder::new();
        let f = Fixture::open(folder.path(), Options::default()).await;
        f.authority.fail_next_owner.set(true);
        let secret = "secret-caller-token";
        let result = f.submit(command(json!({ "vars": { "token": secret } }))).await.unwrap();
        assert_incomplete(&result);
        let before = f.engine.list_runs().await;
        let next = Fixture::open(folder.path(), Options::default()).await;
        let peer = Fixture::open(folder.path(), Options::default()).await;
        let id = result.admission_id();
        let (recovered, concurrent) = futures_util::join!(next.reconcile(id), peer.reconcile(id));
        let recovered = recovered.unwrap();
        assert_eq!(concurrent.unwrap(), recovered);
        let (_, request_id, run_id) = accepted(&recovered);
        assert_eq!((request_id.as_str(), &run_id), (result.request_id(), &before[0]));
        assert_eq!(next.engine.list_runs().await, before);
        assert!(!folder.read("request-admissions.json").contains(secret));
        for (name, text) in folder.read_all("private-execution") {
            assert!(!text.contains(secret), "{name}");
        }
        let state = next.engine.get_state(&run_id).await.unwrap();
        assert_eq!(state.run.vars["token"], "[REDACTED]");
        let inputs = next.stores.execution.get_inputs(&run_id).await.unwrap().unwrap();
        assert_eq!(inputs.vars["token"], secret);
        let ended = next.engine.run(&run_id).await.unwrap();
        assert_eq!(ended.run.status, RunStatus::Completed);
    });
}

#[test]
fn handles_uncertain_initial_persistence_without_invisible_work_or_raw_errors() {
    local(async {
        for boundary in ["sealed", "index-before", "index-after"] {
            let f = Fixture::new().await;
            match boundary {
                "sealed" => f.execution.fail_next_inputs.set(true),
                "index-before" => f.admissions.documents.fail_next_put(When::Before),
                _ => f.admissions.documents.fail_next_put(When::After),
            }
            let error = f.submit(command(json!({}))).await.unwrap_err();
            assert_eq!(*error.code(), ErrorCode::StoreWrite);
            assert_eq!(
                error.message(),
                "Request admission could not be prepared; inspect admissions before retrying"
            );
            assert_eq!(f.stores.requests.list().await.unwrap(), []);
            assert_eq!(f.engine.list_runs().await, Vec::<String>::new());
            let visible = f.service.list(f.authority.clone()).await.unwrap();
            if boundary != "index-after" {
                assert_eq!(visible, []);
                continue;
            }
            let [visible] = &visible[..] else {
                panic!("one admission: {visible:?}");
            };
            let details = to_value(&error.details());
            assert_eq!(details["admissionId"], visible.admission_id());
            assert_eq!(details["requestId"], visible.request_id());
            accepted(&f.reconcile(visible.admission_id()).await.unwrap());
        }
    });
}

#[test]
fn authenticates_the_recovery_binding_and_refuses_missing_protected_input() {
    local(async {
        let f = Fixture::new().await;
        let result = f.submit(command(json!({}))).await.unwrap();
        let id = result.admission_id();
        let records = f.admissions.records();
        let record = records.get(id).await.unwrap().unwrap();
        let forged = Admission {
            generation_id: "forged-generation".to_owned(),
            ..record
        };
        records.put(forged).await.unwrap();
        assert_eq!(*f.reconcile(id).await.unwrap_err().code(), ErrorCode::RunState);
        // Never substitutes defaults.
        f.execution.hide_inputs.set(true);
        assert_eq!(*f.reconcile(id).await.unwrap_err().code(), ErrorCode::RunState);
        assert_eq!(f.engine.list_runs().await.len(), 1);
    });
}

#[test]
fn recovers_the_original_root_while_other_direct_runs_share_its_request() {
    local(async {
        for links in ["recorded", "request-link", "neither-link"] {
            let f = Fixture::with(Options {
                also: Some(FOLLOW_UP),
                ..Options::default()
            })
            .await;
            if links == "neither-link" {
                f.engine.fault.set(Some(StartFault::After));
            }
            let initial = f.submit(command(json!({}))).await.unwrap();
            let records = f.admissions.records();
            let record = records.get(initial.admission_id()).await.unwrap().unwrap();
            let root = f.engine.stranded.take().or(record.run_id.clone()).expect("a root");
            if links == "request-link" {
                records.put(Admission { run_id: None, ..record }).await.unwrap();
            }
            // Both a different workflow and another invocation of the same one are valid
            // associations.
            for workflow_id in ["direct-followup", "program"] {
                f.start(workflow_id, Some(initial.request_id()), json!({})).await;
            }
            let recovered = f.reconcile(initial.admission_id()).await.unwrap();
            assert_eq!(f.engine.list_runs().await.len(), 3);
            assert_eq!(recovered.request_id(), initial.request_id());
            if links != "recorded" {
                assert_incomplete(&recovered);
                continue;
            }
            let (_, request_id, run_id) = accepted(&recovered);
            assert_eq!(run_id, root);
            let request = f.stores.requests.get(&request_id).await.unwrap().unwrap();
            assert_eq!(request.program_run_id, Some(root));
        }
    });
}

#[test]
fn retains_an_unlinked_root_without_manufacturing_missing_policy_after_a_restart() {
    local(async {
        let folder = Folder::new();
        let f = Fixture::open(folder.path(), Options::default()).await;
        // A sensitive value can match the correlation: public vars must not drive recovery.
        f.engine.fault.set(Some(StartFault::AfterWithRepeatedCorrelation));
        let initial = f.submit(command(json!({}))).await.unwrap();
        assert_incomplete(&initial);
        let root = f.engine.stranded.take().unwrap();
        assert!(
            !folder
                .read(&format!("runs/{root}.jsonl"))
                .contains(initial.admission_id())
        );
        let created = f.stores.events.read(&root).await.unwrap().remove(0);
        assert_eq!(
            to_value(&created)["payload"]["vars"].get(SUBMISSION_CORRELATION_VAR),
            None
        );
        f.start("program", Some(initial.request_id()), json!({})).await;
        let reopened = Fixture::open(folder.path(), Options::default()).await;
        let recovered = reopened.reconcile(initial.admission_id()).await.unwrap();
        assert_incomplete(&recovered);
        assert_eq!(recovered.run_id(), Some(root.as_str()));
        assert_eq!(reopened.engine.list_runs().await.len(), 2);
    });
}

#[test]
fn never_replaces_a_recorded_root_whose_protected_inputs_are_missing() {
    local(async {
        let folder = Folder::new();
        let f = Fixture::open(folder.path(), Options::default()).await;
        let (admission_id, _, run_id) = accepted(&f.submit(command(json!({}))).await.unwrap());
        folder.remove(&format!("private-execution/{run_id}.inputs.json"));
        let reopened = Fixture::open(folder.path(), Options::default()).await;
        assert_incomplete(&reopened.reconcile(&admission_id).await.unwrap());
        assert_eq!(reopened.engine.list_runs().await, [run_id]);
    });
}

#[test]
fn preserves_concurrent_settlement_across_reconciliation_and_restart() {
    local(async {
        for status in [
            RequestStatus::Completed,
            RequestStatus::Failed,
            RequestStatus::Cancelled,
        ] {
            let folder = Folder::new();
            let settlement = Options {
                also: Some(if status == RequestStatus::Failed {
                    FAILING
                } else {
                    SETTLEMENT
                }),
                ..Options::default()
            };
            let f = Fixture::open(folder.path(), settlement).await;
            let submitted = command(json!({ "workflowId": "settlement-program" }));
            let admitted = f.submit(submitted).await.unwrap();
            let (admission_id, request_id, run_id) = accepted(&admitted);
            let peer = Fixture::open(folder.path(), settlement).await;
            if status == RequestStatus::Cancelled {
                let reason = Some("operator cancelled".to_owned());
                peer.engine.cancel(&run_id, reason, None, None).await.unwrap();
            } else {
                peer.engine.run(&run_id).await.unwrap();
            }
            let terminal = peer.engine.get_state(&run_id).await.unwrap();
            peer.clock.advance(1_000);
            // Pause recovery at its projection read; another store instance settles the run before
            // recovery receives its stale Request snapshot.
            let (program, requests) = (peer.program(), peer.stores.clone());
            f.requests.before_next_answer(move || {
                Box::pin(async move {
                    let settled = program.settle(&terminal).await.unwrap();
                    assert_eq!(settled.unwrap().status, status);
                })
            });
            f.authority.admitted.set(0);
            assert_eq!(f.reconcile(&admission_id).await.unwrap(), admitted);
            assert_eq!(f.authority.admitted.get(), 0);
            let settled = requests.requests.get(&request_id).await.unwrap().unwrap();
            assert_eq!(
                (settled.status, settled.updated_at > settled.created_at),
                (status, true)
            );
            let restarted = Fixture::open(folder.path(), Options::default()).await;
            let read = async || restarted.stores.requests.get(&request_id).await.unwrap();
            assert_eq!(read().await.as_ref(), Some(&settled));
            // Repeated recovery after settlement must leave the same document intact too.
            assert_eq!(restarted.reconcile(&admission_id).await.unwrap(), admitted);
            let reread = Fixture::open(folder.path(), Options::default()).await;
            assert_eq!(reread.stores.requests.get(&request_id).await.unwrap(), Some(settled));
            assert_eq!(restarted.engine.list_runs().await, [run_id]);
        }
    });
}

#[test]
fn recovers_strict_workflow_inputs_after_a_crash_and_file_store_restart() {
    local(async {
        for fault in [StartFault::Before, StartFault::After] {
            let folder = Folder::new();
            let options = Options {
                strict_inputs: true,
                ..Options::default()
            };
            let f = Fixture::open(folder.path(), options).await;
            f.engine.fault.set(Some(fault));
            let submitted = command(json!({ "vars": { "token": "secret-token" } }));
            let initial = f.submit(submitted).await.unwrap();
            assert_incomplete(&initial);
            let id = initial.admission_id();
            let record = f.admissions.records().get(id).await.unwrap().unwrap();
            assert_eq!(record.run_id, None);
            let peer = Fixture::open(folder.path(), options).await;
            let recovered = peer.reconcile(id).await.unwrap();
            if fault == StartFault::After {
                assert_incomplete(&recovered);
                assert_eq!(peer.engine.list_runs().await, [f.engine.stranded.take().unwrap()]);
                continue;
            }
            let (.., run_id) = accepted(&recovered);
            assert_eq!(peer.engine.list_runs().await, std::slice::from_ref(&run_id));
            let inputs = peer.stores.execution.get_inputs(&run_id).await.unwrap().unwrap();
            assert!(!inputs.vars.contains_key(SUBMISSION_CORRELATION_VAR));
        }
    });
}

#[test]
fn refuses_an_uncorrelated_root_returned_by_a_broken_provider_without_replacing_it() {
    local(async {
        let f = Fixture::new().await;
        f.launches.forgets.set(true);
        let result = f.submit(command(json!({}))).await.unwrap();
        assert_incomplete(&result);
        let roots = f.engine.list_runs().await;
        assert_eq!(roots.len(), 1);
        assert_incomplete(&f.reconcile(result.admission_id()).await.unwrap());
        assert_eq!(f.engine.list_runs().await, roots);
    });
}

#[test]
fn authenticates_root_correlation_during_recovery() {
    local(async {
        for fault in ["public-tamper", "private-missing"] {
            let folder = Folder::new();
            let options = Options {
                strict_inputs: true,
                public_token: true,
                also: None,
            };
            let f = Fixture::open(folder.path(), options).await;
            f.engine.fault.set(Some(StartFault::After));
            let result = f.submit(command(json!({}))).await.unwrap();
            let run_id = f.engine.stranded.take().unwrap();
            let created = f.stores.events.read(&run_id).await.unwrap().remove(0);
            let payload = created.execution_payload_ref.expect("an authenticated creation");
            if fault == "public-tamper" {
                let log = format!("runs/{run_id}.jsonl");
                let text = folder.read(&log);
                assert!(text.contains(result.admission_id()));
                folder.write(&log, &text.replace(result.admission_id(), "forged-public-correlation"));
            } else {
                folder.remove(&format!("private-execution/{payload}.payload.json"));
            }
            let peer = Fixture::open(folder.path(), options).await;
            assert_incomplete(&peer.reconcile(result.admission_id()).await.unwrap());
            assert_eq!(peer.engine.list_runs().await, [run_id]);
        }
    });
}

#[test]
fn refuses_a_legacy_v1_admission_without_fabricating_first_attachment_policy() {
    local(async {
        let f = Fixture::new().await;
        let generation = f.launches.generations.current();
        let definition = f.engine.workflows().remove(0);
        let submitted = command(json!({}));
        let request = Request {
            status: RequestStatus::Decomposing,
            ..Request::new(
                "req_legacy".to_owned(),
                submitted.title.clone(),
                submitted.body.clone(),
                orrery_admission::program::submission_request(&submitted, &f.clock, None).source,
                "2026-10-01T00:00:00.000Z".to_owned(),
                "2026-10-01T00:00:00.000Z".to_owned(),
            )
        };
        let actor = f.authority.actor().clone();
        let record = Admission {
            correlation_version: Some(1),
            ..Admission::new(
                "admission-legacy".to_owned(),
                request.id.clone(),
                f.authority.workspace_id().to_owned(),
                actor.principal_id.clone(),
                definition.id.clone(),
                definition.version.clone(),
                orrery_core::workflow::workflow_revision(&definition),
                generation.snapshot.id.clone(),
                request.created_at.clone(),
                AdmissionState::Prepared,
            )
        };
        // Exact prior format: sealed v1 binding, vars marker, neither root link persisted.
        let vars = [
            ("command", to_value(&submitted)),
            ("request", to_value(&request)),
            ("admission", to_value(&record)),
            ("actor", to_value(&actor)),
        ];
        let sealed = ExecutionInputs::new(
            vars.iter().map(|(name, _)| (*name).to_owned()).collect(),
            vec![],
            record.id.clone(),
            record.workflow_id.clone(),
            record.workflow_version.clone(),
            vars.into_iter().map(|(name, value)| (name.to_owned(), value)).collect(),
        );
        f.stores.execution.put_inputs(sealed).await.unwrap();
        f.admissions.records().put(record.clone()).await.unwrap();
        f.stores.requests.put(request.clone()).await.unwrap();
        let vars = json!({
            "request": to_value(&request),
            SUBMISSION_CORRELATION_VAR: record.id,
            "token": record.id,
        });
        let run_id = f.start("program", Some(&request.id), vars).await;
        let recovered = f.reconcile(&record.id).await.unwrap();
        assert_incomplete(&recovered);
        assert_eq!(recovered.request_id(), request.id);
        assert_eq!(recovered.run_id(), Some(run_id.as_str()));
        assert_eq!(f.engine.list_runs().await, [run_id]);
    });
}
