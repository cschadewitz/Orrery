//! What a submission writes, refuses and shows. From packages/engine/test/request-submission.test.ts.

use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_js::json::to_value;
use orrery_model::submission::{SubmissionResult, SubmissionService as _};
use orrery_model::{OrreryEventPayload, RequestStatus, RunStatus, SUBMISSION_CORRELATION_VAR, SubmissionCommand};
use orrery_plan::{Admission, AdmissionStore as _};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_schema::Parse as _;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::fixture::*;

#[test]
fn admits_linked_owned_work_without_executing_it_and_explicit_runs_stay_request_free() {
    local(async {
        let f = Fixture::new().await;
        let result = f.submit(command(json!({}))).await.unwrap();
        let (admission_id, request_id, run_id) = accepted(&result);
        assert_eq!(
            f.authority.owner(&run_id).await,
            Some(json!({ "principalId": "owner" }))
        );
        let state = f.engine.get_state(&run_id).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Created);
        assert_eq!(state.run.request_id.as_ref(), Some(&request_id));
        assert_eq!(state.run.vars["request"]["id"], request_id);
        let request = f.stores.requests.get(&request_id).await.unwrap().unwrap();
        assert_eq!(request.program_run_id.as_ref(), Some(&run_id));
        assert_eq!(request.status, RequestStatus::Decomposing);
        assert_eq!(
            f.service.inspect(&admission_id, f.authority.clone()).await.unwrap(),
            result
        );
        let direct = f.start("program", None, json!({})).await;
        assert_eq!(f.engine.get_state(&direct).await.unwrap().run.request_id, None);
        assert_eq!(f.stores.requests.list().await.unwrap().len(), 1);
        let events = f.stores.events.read(&run_id).await.unwrap();
        let [event] = &events[..] else {
            panic!("more than the creation: {events:?}");
        };
        let OrreryEventPayload::RunCreated(created) = &event.payload else {
            panic!("{event:?}");
        };
        assert_eq!(created.actor.as_ref().unwrap().principal_id, "owner");
    });
}

#[test]
fn rejects_invalid_and_unsupported_associations_before_side_effects() {
    // What a command cannot even say is refused where it is read.
    for patch in [
        json!({ "requestId": "missing" }),
        json!({ "workItemId": "missing" }),
        json!({ "principalId": "other" }),
        json!({ "actor": { "principalId": "other" } }),
        json!({ "admissionId": "retry" }),
        json!({ "requestAdmissionId": "forged" }),
        json!({ "programRunId": "run-x" }),
        json!({ "overrides": { "nope": true } }),
    ] {
        let mut stated = to_value(&command(json!({})));
        stated
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(SubmissionCommand::parse(&stated).is_err(), "{patch}");
    }
    local(async {
        for patch in [
            json!({ "title": "" }),
            json!({ "title": "  " }),
            json!({ "workflowId": "" }),
            json!({ "vars": { "request": { "id": "forged" } } }),
            json!({ "vars": { SUBMISSION_CORRELATION_VAR: "forged" } }),
        ] {
            let f = Fixture::new().await;
            let error = f.submit(command(patch.clone())).await.unwrap_err();
            assert_eq!(*error.code(), ErrorCode::WorkflowInputInvalid, "{patch}");
            f.assert_untouched().await;
        }
    });
}

#[test]
fn says_what_is_wrong_with_a_command() {
    local(async {
        let f = Fixture::new().await;
        let error = f
            .submit(command(json!({ "title": "", "vars": { "request": 1 } })))
            .await
            .unwrap_err();
        assert_eq!(error.message(), "invalid Request submission");
        assert_eq!(
            to_value(&error.details()),
            json!({
                "errors": [
                    { "path": "title", "message": "Too small: expected string to have >=1 characters" },
                    { "path": "vars", "message": "request and admission correlation are supplied by the submission service" },
                ],
                "warnings": [],
            })
        );
    });
}

#[test]
fn checks_authority_before_invalid_input_diagnostics_and_capture() {
    local(async {
        let f = Fixture::new().await;
        f.authority.refuse("denied");
        let error = f.submit(command(json!({ "title": "", "body": "" }))).await.unwrap_err();
        assert_eq!(error.message(), "denied");
        assert_eq!(f.launches.captured.get(), 0);
        f.assert_untouched().await;
    });
}

#[test]
fn preflights_all_launch_choices_before_request_creation() {
    local(async {
        for patch in [
            json!({ "workflowId": "missing" }),
            json!({ "workflowVersion": "absent" }),
            json!({ "expectedWorkflowRevision": "changed" }),
            json!({ "expectedConfigGeneration": "stale" }),
            json!({ "vars": { "token": 12 } }),
            json!({ "overrides": { "roles": { "builder": "missing" } } }),
        ] {
            let f = Fixture::new().await;
            assert!(f.submit(command(patch.clone())).await.is_err(), "{patch}");
            f.assert_untouched().await;
        }
    });
}

#[test]
fn does_not_expose_other_principals_or_workspaces_and_fails_closed_on_an_unreadable_log() {
    local(async {
        let f = Fixture::new().await;
        let result = f.submit(command(json!({}))).await.unwrap();
        let (admission_id, ..) = accepted(&result);
        let other = Authority::new(f.stores.clone(), "workspace-test", "other");
        assert_eq!(f.service.list(other.clone()).await.unwrap(), []);
        for authority in [other, Authority::new(f.stores.clone(), "elsewhere", "owner")] {
            let inspected = f.service.inspect(&admission_id, authority.clone()).await;
            assert_eq!(*inspected.unwrap_err().code(), ErrorCode::RunState);
            let reconciled = f.service.reconcile(&admission_id, authority).await;
            assert_eq!(*reconciled.unwrap_err().code(), ErrorCode::RunState);
        }
        f.events.unreadable.set(true);
        assert_incomplete(&f.reconcile(&admission_id).await.unwrap());
        assert_eq!(f.engine.list_runs().await.len(), 1);
    });
}

#[test]
fn keeps_one_captured_generation_even_if_configuration_changes_before_launch() {
    local(async {
        let f = Fixture::new().await;
        let launches = Rc::downgrade(&f.launches);
        f.launches.before_start.replace(Some(Rc::new(move || {
            let launches = launches.upgrade().unwrap();
            launches.generation.replace("fixture-generation-2".to_owned());
        })));
        let result = f.submit(command(json!({}))).await.unwrap();
        let (.., run_id) = accepted(&result);
        let state = f.engine.get_state(&run_id).await.unwrap();
        assert_eq!(state.run.vars["capturedGeneration"], "fixture-generation-1");
        assert_eq!(f.launches.captured.get(), 1);
    });
}

#[test]
fn redacts_request_metadata_that_repeats_protected_values_and_keeps_its_source_tag() {
    local(async {
        let f = Fixture::new().await;
        let submitted = command(json!({
            "title": "api feature",
            "body": "api",
            "source": { "kind": "api", "clientId": "api" },
            "labels": ["api"],
            "vars": { "token": "api" },
        }));
        let result = f.submit(submitted).await.unwrap();
        let (_, request_id, run_id) = accepted(&result);
        let request = to_value(&f.stores.requests.get(&request_id).await.unwrap());
        assert_eq!(request["title"], "[REDACTED] feature");
        assert_eq!(request["body"], "[REDACTED]");
        assert_eq!(request["source"], json!({ "kind": "api", "clientId": "[REDACTED]" }));
        assert_eq!(request["labels"], json!(["[REDACTED]"]));
        let inputs = f.stores.execution.get_inputs(&run_id).await.unwrap().unwrap();
        assert_eq!(inputs.vars["request"]["title"], "api feature");
        assert_eq!(inputs.vars["request"]["body"], "api");
    });
}

#[test]
fn admits_strict_workflow_inputs_with_and_without_sensitive_ones() {
    local(async {
        for public_token in [false, true] {
            let options = Options {
                strict_inputs: true,
                public_token,
                also: None,
            };
            let f = Fixture::with(options).await;
            let result = f
                .submit(command(json!({ "vars": { "token": "valid-token" } })))
                .await
                .unwrap();
            let (admission_id, request_id, run_id) = accepted(&result);
            let created = f.stores.events.read(&run_id).await.unwrap().remove(0);
            let payload = created.execution_payload_ref.expect("an authenticated creation");
            let original = f
                .stores
                .execution
                .get_payload(&run_id, &payload, "run.created")
                .await
                .unwrap();
            assert_eq!(original["requestAdmissionId"], admission_id);
            let inputs = f.stores.execution.get_inputs(&run_id).await.unwrap().unwrap();
            let mut names: Vec<&str> = inputs.vars.keys().map(String::as_str).collect();
            names.sort_unstable();
            assert_eq!(names, ["capturedGeneration", "request", "token"]);
            assert_eq!(inputs.vars["token"], "valid-token");
            assert_eq!(inputs.vars["request"]["id"], request_id);
            assert_eq!(inputs.vars["capturedGeneration"], "fixture-generation-1");
            accepted(&f.reconcile(&admission_id).await.unwrap());
        }
    });
}

#[test]
fn still_rejects_invalid_caller_inputs_before_strict_schema_admission() {
    local(async {
        for vars in [json!({ "unexpected": "caller-value" }), json!({ "token": 42 })] {
            let options = Options {
                strict_inputs: true,
                ..Options::default()
            };
            let f = Fixture::with(options).await;
            let error = f.submit(command(json!({ "vars": vars }))).await.unwrap_err();
            assert_eq!(*error.code(), ErrorCode::WorkflowInputInvalid);
            f.assert_untouched().await;
        }
    });
}

#[test]
fn refuses_providers_without_the_protected_correlation_contract_before_side_effects() {
    local(async {
        let f = Fixture::new().await;
        f.launches.uncorrelated.set(true);
        let error = f.submit(command(json!({}))).await.unwrap_err();
        assert_eq!(*error.code(), ErrorCode::NotSupported);
        f.assert_untouched().await;
    });
}

#[test]
fn admits_fresh_work_without_scanning_an_unrelated_unreadable_protected_run() {
    local(async {
        let folder = Folder::new();
        let f = Fixture::open(folder.path(), Options::default()).await;
        let unrelated = f.start("program", None, json!({ "token": "unrelated-secret" })).await;
        let created = f.stores.events.read(&unrelated).await.unwrap().remove(0);
        let payload = created.execution_payload_ref.unwrap();
        folder.remove(&format!("private-execution/{payload}.payload.json"));
        assert!(f.stores.events.read(&unrelated).await.is_err());
        let listed = f.events.listed.get();
        let result = f.submit(command(json!({}))).await.unwrap();
        let (admission_id, ..) = accepted(&result);
        assert_eq!(f.events.listed.get(), listed);
        // Known correlation recovery still checks its own authenticated root.
        assert_eq!(f.reconcile(&admission_id).await.unwrap(), result);
    });
}

#[test]
fn filters_admissions_no_longer_in_workflow_scope_but_propagates_current_authority_failures() {
    local(async {
        let f = Fixture::new().await;
        let result = f.submit(command(json!({}))).await.unwrap();
        let records = f.admissions.records();
        let record = records.get(result.admission_id()).await.unwrap().unwrap();
        let hidden = Admission {
            id: "hidden-admission".to_owned(),
            workflow_id: "hidden".to_owned(),
            ..record
        };
        records.put(hidden).await.unwrap();
        f.authority
            .check
            .replace(Rc::new(|command| match command.workflow_id.as_deref() {
                Some("hidden") => Err(OrreryError::new(ErrorCode::WorkflowNotFound, "unavailable")),
                _ => Ok(()),
            }));
        assert_eq!(
            f.service.list(f.authority.clone()).await.unwrap(),
            std::slice::from_ref(&result)
        );
        f.authority.check.replace(Rc::new(|command| match command.workflow_id {
            Some(_) => Err(OrreryError::plain("authority unavailable")),
            None => Ok(()),
        }));
        let error = f.service.list(f.authority.clone()).await.unwrap_err();
        assert_eq!(error.message(), "authority unavailable");
    });
}

#[test]
fn a_key_needs_the_retry_ledger() {
    local(async {
        let f = Fixture::new().await;
        let retry = orrery_model::admission_retry::RetryOptions::keyed("again");
        let refused = f
            .service
            .submit(command(json!({})), f.authority.clone(), Some(retry.clone()))
            .await;
        assert_eq!(refused.unwrap_err().message(), "Retry admission is not configured");
        let refused = f
            .service
            .submit_retry(&command(json!({})), retry, f.authority.clone())
            .await;
        assert_eq!(*refused.unwrap_err().code(), ErrorCode::NotSupported);
        f.assert_untouched().await;
    });
}

#[test]
fn an_admission_reads_as_the_wire_has_it() {
    local(async {
        let f = Fixture::new().await;
        let result = f.submit(command(json!({}))).await.unwrap();
        let (admission_id, request_id, run_id) = accepted(&result);
        let wire: Json = json!({
            "state": "accepted", "admissionId": admission_id, "requestId": request_id, "runId": run_id,
        });
        assert_eq!(to_value(&result), wire);
        let listed: Vec<SubmissionResult> = f.service.list(f.authority.clone()).await.unwrap();
        assert_eq!(to_value(&listed), json!([wire]));
    });
}
